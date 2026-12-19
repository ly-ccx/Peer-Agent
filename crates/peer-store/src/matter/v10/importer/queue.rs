//! v9 queue rows are source locators, never self-attested execution receipts.
//! Inspect the already ordered, validated direct sources once per registration.
use super::*;

#[derive(Default)]
struct History {
    source: Option<String>,
    anchor: bool,
    repeated_terminal: bool,
    terminal: Option<&'static str>,
    conflict: bool,
    cause: Option<String>,
}
impl History {
    fn observe(&mut self, source: &str, row: &Value, anchor: bool, chain: &[String]) {
        if let Some(first) = &self.source {
            if first != source {
                // A verified handoff may finish an earlier input. Siblings
                // have no such relation even when their input IDs collide.
                let position = |id: &str| chain.iter().position(|c| c == id);
                self.conflict |=
                    !matches!((position(first),position(source)),(Some(a),Some(b)) if a<b);
            }
        } else {
            self.source = Some(source.to_owned());
        }
        if anchor {
            self.conflict |= self.anchor || self.terminal.is_some();
            self.anchor = true;
            return;
        }
        let state = match (row["kind"].as_str(), row["role"].as_str()) {
            (Some("agent_reply"), Some("assistant"))
                if row["content"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty()) =>
            {
                "answered"
            }
            (Some("system_card"), Some("assistant")) if row["card"] == "agent_unavailable" => {
                self.cause = row["meta"]["errorCode"]
                    .as_str()
                    .filter(|s| {
                        s.len() <= 64 && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                    })
                    .map(str::to_owned);
                "failed"
            }
            (Some("agent_turn"), Some("assistant")) => {
                match row["meta"]["diagnosticTiming"]["outcome"].as_str() {
                    Some("stopped" | "cancelled") => "cancelled",
                    Some("completed" | "success" | "done" | "yielded") | None => return,
                    Some("error") => "failed",
                    _ => {
                        self.conflict = true;
                        return;
                    }
                }
            }
            (Some("system_card"), _) if row["card"] == "agent_stopped" => "cancelled",
            (Some("system_card"), _)
                if matches!(
                    row["card"].as_str(),
                    Some(
                        "matter_delivery" | "matter_candidate_review" | "decision_gate" | "notice"
                    )
                ) =>
            {
                return;
            }
            (
                Some(
                    "direct_tool_step" | "tool_use" | "tool_result" | "thinking"
                    | "context_boundary",
                ),
                _,
            ) => return,
            _ => {
                self.conflict = true;
                return;
            }
        };
        self.conflict |= !self.anchor;
        if state != "failed" {
            self.cause = None;
        }
        self.repeated_terminal |= self.terminal.replace(state).is_some();
    }
}
#[derive(serde::Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Progress {
    input_id: Option<String>,
    executed_input_id: Option<String>,
    completed_input_ids: BTreeSet<String>,
    abandoned_input_ids: BTreeSet<String>,
    explicit_retries: BTreeMap<String, String>,
    quarantined_inputs: BTreeMap<String, String>,
    #[serde(rename = "consumedAt")]
    _consumed_at: Option<String>,
}
// Without rows, no per-input classification can quarantine a dangling cursor.
pub(super) fn empty_cursor(path: &Path) -> Result<bool> {
    let Ok(progress) = serde_json::from_slice::<Progress>(&fs::read(path)?) else {
        return Ok(false);
    };
    Ok(progress.input_id.is_none()
        && progress.executed_input_id.is_none()
        && progress.completed_input_ids.is_empty()
        && progress.abandoned_input_ids.is_empty()
        && progress.explicit_retries.is_empty()
        && progress.quarantined_inputs.is_empty())
}

pub(super) struct QueueProof {
    positions: BTreeMap<String, usize>,
    history: BTreeMap<String, History>,
    progress: Progress,
    through: Option<usize>,
    valid: bool,
    digest: String,
    chain: BTreeSet<String>,
}
impl QueueProof {
    pub(super) fn load(
        db: &Connection,
        s: &ArchiveScope,
        archive: &Path,
        src: &SnapshotSource,
        entries: &[ArchiveEntry],
    ) -> Result<Option<Self>> {
        let mut sources = entries.iter().filter(|e| {
            e.scope == *s && e.kind == Queue && e.legacy_key == "input-queue.jsonl" && e.authorized
        });
        let Some(queue) = sources.next() else {
            return Ok(None);
        };
        let mut valid = sources.next().is_none() && queue.bytes == queue.line_boundary;
        let mut positions = BTreeMap::new();
        for (n, line) in BufReader::new(File::open(archive.join(&queue.digest))?)
            .lines()
            .enumerate()
        {
            let v: Value = serde_json::from_str(&line?).unwrap_or(Value::Null);
            let Some(input) = v["inputId"].as_str().filter(|x| !x.is_empty()) else {
                valid = false;
                continue;
            };
            valid &= v["workspaceId"] == s.workspace_id
                && positions.insert(input.to_owned(), n).is_none();
        }
        let mut cursors = entries.iter().filter(|e| e.scope == *s && e.kind == Cursor);
        let progress = if let Some(c) = cursors.next() {
            valid &= c.authorized && cursors.next().is_none();
            serde_json::from_slice::<Progress>(&fs::read(archive.join(&c.digest))?).unwrap_or_else(
                |_| {
                    valid = false;
                    Progress::default()
                },
            )
        } else {
            Progress::default()
        };
        let through = progress
            .input_id
            .as_ref()
            .and_then(|id| positions.get(id))
            .copied();
        valid &= progress.input_id.is_none() || through.is_some();
        if let Some(id) = &progress.executed_input_id {
            valid &= positions.get(id).is_some_and(|p| Some(*p) <= through);
        }
        // Completed IDs can outlive compacted queue rows (the KXT backlog).
        // Only current rows consume those hints. Cursor positions above and
        // unresolved retry/quarantine references must still resolve exactly.
        valid &= progress
            .abandoned_input_ids
            .iter()
            .chain(progress.explicit_retries.keys())
            .chain(progress.quarantined_inputs.keys())
            .all(|id| positions.contains_key(id));
        let l = src.logical(s)?;
        let reg = src
            .registrations
            .iter()
            .find(|r| r.scope == *s)
            .ok_or(Error::Unknown)?;
        let chain = reg.chain.iter().chain(&reg.siblings).cloned().collect();
        let mut history = BTreeMap::<String, History>::new();
        let mut q = db.prepare("SELECT c,line FROM ordered WHERE l=? ORDER BY seq")?;
        let mut rows = q.query([l])?;
        while let Some(row) = rows.next()? {
            let source: String = row.get(0)?;
            let m: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
            let mut seen = BTreeSet::new();
            if let Some(id) = m["inputId"].as_str().filter(|i| positions.contains_key(*i)) {
                let h = history.entry(id.into()).or_default();
                let anchor = m["kind"] == "user_input";
                if anchor {
                    h.conflict |= m["role"] != "user" || m["id"] != format!("input-{id}");
                } else {
                    seen.insert(id);
                }
                h.observe(&source, &m, anchor, &reg.chain);
            }
            for field in ["replyTo", "userInputs"] {
                let refs = &m[field];
                for key in refs
                    .as_array()
                    .into_iter()
                    .flatten()
                    .chain(std::iter::once(refs))
                    .filter_map(Value::as_str)
                {
                    let id = key.strip_prefix("input-").unwrap_or(key);
                    if positions.contains_key(id) && seen.insert(id) {
                        history
                            .entry(id.into())
                            .or_default()
                            .observe(&source, &m, false, &reg.chain);
                    }
                }
            }
        }
        Ok(Some(Self {
            positions,
            history,
            progress,
            through,
            valid,
            digest: queue.digest.clone(),
            chain,
        }))
    }
    pub(super) fn normalized(&self, v: &Value) -> Result<Option<Value>> {
        let input = v["inputId"].as_str().ok_or(Error::Unknown)?;
        let n = *self.positions.get(input).ok_or(Error::Unknown)?;
        let at =
            chrono::DateTime::parse_from_rfc3339(v["createdAt"].as_str().ok_or(Error::Unknown)?)
                .map_err(|_| Error::Unknown)?
                .timestamp_millis();
        let target = &v["threadTarget"];
        let h = self.history.get(input);
        let p = &self.progress;
        if !self.valid
            || !v["text"].is_string()
            || !v["surface"].is_string()
            || (p.explicit_retries.contains_key(input)
                && (Some(n) > self.through || !h.is_some_and(|h| h.anchor && h.terminal.is_some())))
            || p.quarantined_inputs.contains_key(input)
            || h.is_some_and(|h| h.conflict || (h.repeated_terminal && Some(n) > self.through))
        {
            return Err(Error::Unknown);
        }
        if target["kind"] == "matter"
            && Some(n) <= self.through
            && target["matterId"].as_str().is_some_and(|id| !id.is_empty())
            && (v["matterId"].is_null() || v["matterId"] == target["matterId"])
        {
            return Ok(None);
        }
        if !v["matterId"].is_null() {
            return Err(Error::Unknown);
        }
        match target["kind"].as_str() {
            None if target.is_null() => {}
            Some("main_chat") if target["matterId"].is_null() => {}
            Some("direct")
                if target["conversationId"].as_str().is_some_and(|s| {
                    self.chain.contains(s) && h.is_none_or(|h| h.source.as_deref() == Some(s))
                }) => {}
            _ => return Err(Error::Unknown),
        }
        let state = if p.abandoned_input_ids.contains(input) {
            if h.is_some() || p.completed_input_ids.contains(input) {
                return Err(Error::Unknown);
            }
            "cancelled"
        } else if let Some(status) = h.and_then(|h| h.terminal) {
            status
        } else if Some(n) <= self.through && h.is_some_and(|h| h.anchor) {
            // A consumed anchor alone proves neither delivery nor admission.
            return Ok(None);
        } else if h.is_none() && Some(n) > self.through && !p.completed_input_ids.contains(input) {
            "unexecuted"
        } else {
            return Err(Error::Unknown);
        };
        // LockedConversationRuntime carries neither the selected model nor a
        // host-verified policy/provider digest. Do not synthesize an admission.
        Ok(Some(
            json!({"inputId":input,"inputRef":format!("archive:queue:{}:{n}",self.digest),
            "at":at,"state":state,"cause":h.and_then(|h|h.cause.as_deref()),"retryable":state=="unexecuted"}),
        ))
    }
}
