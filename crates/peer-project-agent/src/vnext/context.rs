use super::{Result, VNextError as Error, db};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn incomplete(id: &str, reason: &'static str) -> Error {
    Error::ContextIncomplete {
        missing_ref: id.into(),
        reason,
    }
}
#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub workspace: &'a str,
    pub run: db::Run<'a>,
    pub mail_seq: Option<i64>,
}
/// Source is host-owned and resolves only authorized, task-bound references.
pub trait Source {
    /// Live sources resolve these under the current profile and policy, on
    /// both admission and commit. Isolated snapshots carry their own binding.
    fn runtime_policy(&self, _: Target<'_>, contract: &Value) -> Result<(String, u64)> {
        Ok((
            contract["runtimeIdentity"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| incomplete("runtime", "missing"))?
                .into(),
            contract["permissionVersion"]
                .as_u64()
                .ok_or_else(|| incomplete("permission", "missing"))?,
        ))
    }
    fn read(&self, target: Target<'_>, id: &str) -> Result<Vec<u8>>;
    fn summary(&self, _: Target<'_>) -> Result<Option<String>> {
        Ok(None)
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct Identity {
    pub workspace_id: String,
    pub bot_id: String,
    pub logical_conversation_id: String,
    pub matter_id: String,
    pub brief_revision: i64,
    pub run_id: String,
    pub session_id: String,
    pub epoch: i64,
    pub attempt_no: i64,
    pub result_id: Option<String>,
    pub mail_seq: Option<i64>,
    pub writer_generation: i64,
    pub runtime_identity: String,
    pub permission_version: u64,
}
#[derive(Debug, PartialEq)]
pub struct Context {
    pub identity: Identity,
    pub system_context: String,
    pub untrusted_facts: Vec<String>,
    pub next_before_seq: Option<i64>,
    pub artifact_digest: BTreeMap<String, String>,
    pub input_tokens: usize,
    seal: String,
    budget: usize,
}
impl Context {
    pub fn revalidate(
        &self,
        k: &db::MatterKernelV10,
        t: Target<'_>,
        src: &impl Source,
        now: i64,
    ) -> Result<()> {
        let fresh = select(k, t, src, &self.system_context, self.budget, now)?;
        if fresh != *self {
            return Err(Error::Conflict);
        }
        Ok(())
    }
}
/// Charge serialized UTF-8 bytes as a conservative upper bound for byte-token models.
pub fn select(
    k: &db::MatterKernelV10,
    t: Target<'_>,
    src: &impl Source,
    rules: &str,
    budget: usize,
    now: i64,
) -> Result<Context> {
    let r = t.run;
    let snap = k.read_task_turn_context(t.workspace, r.matter, r.run, r.epoch, t.mail_seq, 8)?;
    let a = &snap.authority;
    let m = &a.matter;
    let run = &a.run;
    if run.version != r.version
        || !a.current_slot
        || m.brief_revision != run.brief_revision
        || m.status == "cancelled"
    {
        return Err(Error::StaleEpoch);
    }
    let primary = if let Some(q) = &snap.target {
        if !matches!(q.kind.as_str(), "question" | "settled")
            || q.state != "leased"
            || q.lease_until.is_none_or(|v| v <= now)
        {
            return Err(Error::StaleEpoch);
        }
        json!([q.kind, q.payload_json])
    } else {
        let g = snap
            .gates
            .iter()
            .rev()
            .find(|g| g.status == "answered" && g.created_by_run_id.as_deref() == Some(r.run))
            .ok_or(Error::SourceMissing)?;
        json!([g.gate_id, g.questions_json, g.answers_json])
    };
    let contract: Value =
        serde_json::from_str(&run.contract_json).map_err(|_| Error::Incompatible)?;
    let (runtime_identity, permission_version) = src.runtime_policy(t, &contract)?;
    let identity = Identity {
        workspace_id: m.scope.clone(),
        bot_id: m.owner_bot_id.clone(),
        logical_conversation_id: m.logical_conversation_id.clone(),
        matter_id: m.matter_id.clone(),
        brief_revision: m.brief_revision,
        run_id: run.run_id.clone(),
        session_id: run.session_id.clone(),
        epoch: r.epoch,
        attempt_no: run.attempt_no,
        result_id: snap.result.as_ref().map(|v| v.result_id.clone()),
        mail_seq: t.mail_seq,
        writer_generation: snap.generation,
        runtime_identity,
        permission_version,
    };
    let mut facts = vec![
        json!([
            primary,
            m.waiting_json,
            m.brief_json,
            contract["acceptance"],
            snap.result
                .as_ref()
                .map(|x| (&x.verification_json, &x.evidence_digest))
        ])
        .to_string(),
    ];
    if let Some(res) = snap.result.as_ref()
        && let Ok(parsed) = serde_json::from_str::<Value>(&res.verification_json)
        && (parsed.get("evidenceFacts").is_some()
            || parsed.get("attentionFlags").is_some()
            || parsed.get("worktreeFacts").is_some())
    {
        let mut objective = serde_json::Map::new();
        if let Some(evidence) = parsed.get("evidenceFacts") {
            objective.insert("evidenceFacts".into(), evidence.clone());
        }
        if let Some(flags) = parsed.get("attentionFlags") {
            objective.insert("attentionFlags".into(), flags.clone());
        }
        if let Some(wf) = parsed.get("worktreeFacts") {
            objective.insert("worktreeFacts".into(), wf.clone());
        }
        facts.push(json!({"hostExecutionEvidence": objective}).to_string());
    }
    let mut omitted = BTreeMap::new();
    let mut attachments = vec![];
    let mut registered = snap.artifact_digests;
    if let Some(refs) = contract.get("artifacts") {
        for (id, expected) in refs.as_object().ok_or(Error::Incompatible)? {
            let sha = expected.as_str().ok_or(Error::Incompatible)?;
            if registered
                .insert(id.clone(), sha.into())
                .is_some_and(|old| old != sha)
            {
                return Err(incomplete(id, "digest mismatch"));
            }
        }
    }
    for (id, expected) in &registered {
        let bytes = src.read(t, id).map_err(|e| match e {
            Error::SourceMissing => incomplete(id, "missing"),
            other => other,
        })?;
        if digest(&bytes) != *expected {
            return Err(incomplete(id, "digest mismatch"));
        }
        let body = String::from_utf8(bytes).map_err(|_| incomplete(id, "encoding"))?;
        if body.trim().is_empty() {
            return Err(incomplete(id, "empty"));
        }
        attachments.push((id.clone(), body));
    }
    let mut history = BTreeMap::<i64, Vec<_>>::new();
    for h in &snap.history {
        history
            .entry(h.reply_to_seq.unwrap_or(h.seq))
            .or_default()
            .push((&h.kind, &h.payload_json));
    }
    let mut cursor = snap.next_before_seq;
    let limit = budget.saturating_mul(3) / 4;
    let size = |v: &Vec<String>| json!([rules, v]).to_string().len();
    if size(&facts) > limit {
        return Err(incomplete("target", "budget"));
    }
    for (id, mut body) in attachments {
        let hash = digest(&body);
        let full = body.len();
        let mut n = full.min(limit - size(&facts));
        loop {
            truncate(&mut body, n);
            facts.push(json!([id, body]).to_string());
            if size(&facts) <= limit {
                break;
            }
            facts.pop();
            if body.is_empty() {
                break;
            }
            n = body.len() / 2;
        }
        if body.len() != full {
            omitted.insert(id, hash);
        }
    }
    let start = facts.len();
    let mut cut = !omitted.is_empty();
    for (seq, pair) in history.into_iter().rev() {
        let text = json!([seq, pair]).to_string();
        facts.insert(start, text);
        if cut || size(&facts) > limit {
            cut = true;
            omitted.insert(format!("question-{seq}"), digest(facts.remove(start)));
            cursor = Some(cursor.unwrap_or(0).max(seq + 1));
        }
    }
    if let Some(mut s) = src.summary(t)? {
        let hash = digest(&s);
        let len = s.len();
        truncate(&mut s, 1000.min(limit - size(&facts)));
        facts.push(s.clone());
        if size(&facts) > limit || cut {
            facts.pop();
            s.clear();
        }
        if s.len() != len {
            omitted.insert("summary".into(), hash);
        }
    }
    let seal = digest(
        json!([
            m.revision,
            run.contract_digest,
            snap.target,
            snap.gates,
            snap.result
        ])
        .to_string(),
    );
    Ok(Context {
        identity,
        system_context: rules.into(),
        input_tokens: size(&facts),
        untrusted_facts: facts,
        next_before_seq: cursor,
        artifact_digest: omitted,
        seal,
        budget,
    })
}
fn truncate(s: &mut String, mut n: usize) {
    n = n.min(s.len());
    while !s.is_char_boundary(n) {
        n -= 1
    }
    s.truncate(n)
}

/// Foreground admission consumes explicit references plus public receipts only.
/// The caller passes a projection already authorized for the current main chat.
pub fn foreground(
    snapshot: &peer_protocol::projection::ReadProjectionV1Response,
    explicit: &[&str],
) -> Vec<String> {
    use peer_protocol::projection::TimelineState;
    snapshot
        .items
        .iter()
        .filter_map(|item| {
            if explicit.contains(&item.matter_id.as_str()) {
                Some(json!([item.matter_id, item.display, item.verification]).to_string())
            } else if item.timeline.status == TimelineState::Acked
                && item.timeline.message_id.is_some()
            {
                item.finalization.summary.clone()
            } else {
                None
            }
        })
        .collect()
}
