//! Only a live dispatch can issue a blob. A committed file alone never authorizes a read.
use super::*;
use crate::{ToolArtifactFormat, ToolArtifactRef, ToolArtifactStore, ToolArtifactWindow};
type Stored<T> = std::result::Result<T, StoreError>;
const DENY: StoreError = StoreError::ExecutionChanged;

fn active(s: &Session, db: &Connection) -> Stored<()> {
    if s.sealed || !db.prepare("SELECT 1 FROM logical_conversations l WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=? AND coalesce((SELECT max(generation) FROM foreground_boundaries b WHERE b.logical_conversation_id=l.logical_conversation_id),0)=?").map_err(denied)?.exists(params![s.workspace,s.bot,s.logical,s.generation]).map_err(denied)? {return Err(DENY)}
    Ok(())
}
fn dispatched(s: &Session, db: &Connection, call: &str) -> Stored<()> {
    active(s, db)?;
    let (_, run) = state(db, s.token()).map_err(denied)?.ok_or(DENY)?;
    if !run.valid()
        || run.identity.stream_id != s.turn
        || !run
            .pending_tools
            .iter()
            .any(|p| p.tool_call_id == call && p.phase == Dispatch::Dispatching)
    {
        return Err(DENY);
    }
    Ok(())
}
impl ForegroundSession {
    pub fn publish_artifact(
        &self,
        call: &str,
        output: &Value,
        file: bool,
        cancel: &impl Fn() -> bool,
    ) -> Stored<ToolArtifactRef> {
        let encoded = if file {
            output["content"].as_str().ok_or(DENY)?.as_bytes().to_vec()
        } else {
            serde_json::to_vec(output).map_err(denied)?
        };
        let digest = hash(&encoded);
        let id = uuid::Uuid::new_v4().to_string();
        let (home, l) = self.access(|s, db| {
            dispatched(s, db, call)?;
            db.execute(
                "INSERT INTO foreground_artifacts VALUES(?,?,?,?,?,?,?,?,?,?,'pending')",
                params![
                    s.workspace,
                    s.logical,
                    s.generation,
                    s.attempt,
                    s.turn,
                    call,
                    id,
                    digest,
                    if file { "utf8" } else { "json" },
                    encoded.len()
                ],
            )
            .map_err(denied)?;
            Ok((s.home.clone(), s.logical.clone()))
        })?;
        let store = ToolArtifactStore::private(&home, id.clone());
        let r = if file {
            store.publish_utf8(&l, output["content"].as_str().ok_or(DENY)?, cancel)
        } else {
            store.publish_json(&l, output, cancel)
        }
        .map_err(denied)?;
        self.access(|s, db| {
            dispatched(s, db, call)?;
            let changed = db
                .execute(
                    "UPDATE foreground_artifacts SET commit_state='committed'
                 WHERE workspace_id=? AND logical_conversation_id=? AND generation=?
                 AND attempt_id=? AND turn_id=? AND tool_call_id=? AND artifact_id=?
                 AND content_digest=? AND byte_len=? AND format=? AND commit_state='pending'",
                    params![
                        s.workspace,
                        s.logical,
                        s.generation,
                        s.attempt,
                        s.turn,
                        call,
                        id,
                        r.sha256,
                        r.bytes,
                        if file { "utf8" } else { "json" }
                    ],
                )
                .map_err(denied)?;
            if changed != 1 {
                return Err(DENY);
            }
            Ok(r)
        })
    }
    pub fn read_artifact(
        &self,
        r: &ToolArtifactRef,
        offset: u64,
        length: usize,
        cancel: &impl Fn() -> bool,
    ) -> Stored<ToolArtifactWindow> {
        let lookup = |s: &mut Session, db: &Connection| {
            active(s, db)?;
            if s.logical != r.conversation_id {
                return Err(DENY);
            }
            let fmt = match r.format {
                ToolArtifactFormat::Utf8 => "utf8",
                ToolArtifactFormat::Json => "json",
                _ => return Err(DENY),
            };
            let mut q=db.prepare("SELECT f.artifact_id,x.record_json,x.digest,f.turn_id,f.tool_call_id
 FROM foreground_artifacts f JOIN foreground_execution_records x USING(logical_conversation_id,generation,attempt_id,turn_id)
 JOIN turn_attempts a ON a.attempt_id=f.attempt_id
 JOIN turn_attempts cur ON cur.attempt_id=? AND cur.logical_conversation_id=f.logical_conversation_id
 JOIN timeline_outbox o ON o.target_logical_conversation_id=f.logical_conversation_id AND o.deterministic_message_id=a.input_ref
 JOIN timeline_outbox c ON c.target_logical_conversation_id=f.logical_conversation_id AND c.deterministic_message_id=cur.input_ref
 WHERE f.workspace_id=? AND f.logical_conversation_id=? AND f.generation=? AND f.content_digest=? AND f.byte_len=? AND f.format=? AND f.commit_state='committed'
 AND a.attempt_kind='foreground' AND cur.attempt_kind='foreground' AND (a.state='answered' OR a.attempt_id=cur.attempt_id)
 AND (o.payload_json->>'matterId') IS (c.payload_json->>'matterId')
 AND (o.payload_json->>'briefRevision') IS (c.payload_json->>'briefRevision')
 AND (o.payload_json->>'reopenEpoch') IS (c.payload_json->>'reopenEpoch')
 AND x.record_json->>'kind'='direct_tool_step' AND EXISTS(SELECT 1 FROM json_each(x.record_json,'$.segments') sg WHERE sg.value->>'toolCallId'=f.tool_call_id) ORDER BY f.rowid DESC").map_err(denied)?;
            let mut rows = q
                .query(params![
                    s.attempt,
                    s.workspace,
                    s.logical,
                    s.generation,
                    r.sha256,
                    r.bytes,
                    fmt
                ])
                .map_err(denied)?;
            while let Some(row) = rows.next().map_err(denied)? {
                let raw: String = row.get(1).map_err(denied)?;
                let step: Value = serde_json::from_str(&raw).map_err(denied)?;
                let call: String = row.get(4).map_err(denied)?;
                if hash(raw.as_bytes()) != row.get::<_, String>(2).map_err(denied)?
                    || step["turnId"] != row.get::<_, String>(3).map_err(denied)?
                    || step["pending"] == true
                {
                    return Err(DENY);
                }
                if step["segments"].as_array().is_some_and(|segments| {
                    segments.iter().any(|seg| {
                        let result = &seg["result"];
                        seg["toolCallId"] == call
                            && result["toolCallId"] == call
                            && result["status"] == "success"
                            && step["permissionGrants"].as_array().is_some_and(|grants| {
                                grants.iter().any(|g| {
                                    g["granted"] == true
                                        && g["toolCallId"] == call
                                        && g["grantId"].is_string()
                                        && g["grantId"] == result["evidence"]["permissionGrantId"]
                                })
                            })
                            && result["output"]["nativeContentRef"] == json!(r)
                    })
                }) {
                    return Ok((s.home.clone(), row.get::<_, String>(0).map_err(denied)?));
                }
            }
            Err(DENY)
        };
        let origin = self.access(lookup)?;
        let window = ToolArtifactStore::private(&origin.0, origin.1.clone())
            .read_window(&r.conversation_id, r, offset, length, cancel)
            .map_err(denied)?;
        if self.access(lookup)? != origin {
            return Err(DENY);
        }
        Ok(window)
    }
}
