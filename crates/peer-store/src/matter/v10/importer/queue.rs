//! v9 queue rows are source locators, never self-attested execution receipts.
//! Inspect the already ordered, validated direct sources once per registration.
use super::*;

#[derive(Default)]
struct History {
    source: Option<String>,
    anchor: bool,
    terminal: Option<&'static str>,
    conflict: bool,
    cause: Option<String>,
}
impl History {
    fn observe(&mut self, source: &str, row: &Value, anchor: bool) {
        if self.source.as_deref().is_some_and(|s| s != source) {
            self.conflict = true;
        }
        self.source = Some(source.to_owned());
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
                    Some("completed" | "success") => return,
                    _ => {
                        self.conflict = true;
                        return;
                    }
                }
            }
            _ => {
                self.conflict = true;
                return;
            }
        };
        self.conflict |= !self.anchor || self.terminal.replace(state).is_some();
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
        let mut valid = sources.next().is_none();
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
            if let Some(id) = m["inputId"].as_str().filter(|i| positions.contains_key(*i)) {
                let h = history.entry(id.into()).or_default();
                h.conflict |= m["role"] != "user"
                    || m["kind"] != "user_input"
                    || m["id"] != format!("input-{id}");
                h.observe(&source, &m, true);
            }
            let mut seen = BTreeSet::new();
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
                            .observe(&source, &m, false);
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
    pub(super) fn normalized(&self, v: &Value) -> Result<Value> {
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
            || !v["matterId"].is_null()
            || p.explicit_retries.contains_key(input)
            || p.quarantined_inputs.contains_key(input)
            || h.is_some_and(|h| h.conflict)
        {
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
        } else if h.is_none() && Some(n) > self.through && !p.completed_input_ids.contains(input) {
            "unexecuted"
        } else {
            return Err(Error::Unknown);
        };
        // LockedConversationRuntime carries neither the selected model nor a
        // host-verified policy/provider digest. Do not synthesize an admission.
        Ok(
            json!({"inputId":input,"inputRef":format!("archive:queue:{}:{n}",self.digest),
            "at":at,"state":state,"cause":h.and_then(|h|h.cause.as_deref()),"retryable":state=="unexecuted"}),
        )
    }
}
