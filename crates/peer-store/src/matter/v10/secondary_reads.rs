//! A provider can discover another file read after dispatch. It cannot lend
//! the slot, change the original grant or survive an owner change.
use super::*;
use peer_protocol::{
    ConversationDispatchPhase, ConversationExecutionPhase, LocalReadPermissionScope,
};

fn identity(db: &Connection, c: ForegroundExecution, row: &Value) -> Result<(String, String)> {
    c.check(db, false)?;
    let (_, run) = foreground_state::state(db, c)?.ok_or(Error::Fenced)?;
    let [p] = run.pending_tools.as_slice() else {
        return Err(Error::Fenced);
    };
    let scope: LocalReadPermissionScope =
        serde_json::from_value(row["approvalScope"].clone()).map_err(|_| Error::Fenced)?;
    let digest = peer_protocol::approval_args_digest(
        &serde_json::json!({"originalArgsDigest":p.args_digest,"readScope":scope}),
    )
    .map_err(|_| Error::Invalid)?;
    if !run.valid()
        || run.phase != ConversationExecutionPhase::Active
        || run.identity.stream_id != c.turn
        || run.identity.conversation_id != c.logical
        || p.phase != ConversationDispatchPhase::Dispatching
        || !matches!(
            p.capability_id.as_str(),
            "local.git.query" | "local.search.aggregate"
        )
        || p.capability_id != scope.capability_id
        || !Path::new(&scope.path).is_absolute()
        || !scope
            .workspace_path
            .as_deref()
            .is_some_and(|path| Path::new(path).is_absolute())
        || p.admission.as_ref().is_none_or(|a| {
            a.workspace_id != c.fence.workspace || row["policyRevision"] != a.policy_revision
        })
        || row["state"] != "open"
        || row["workspaceId"] != c.fence.workspace
        || row["conversationId"] != c.logical
        || row["turnId"] != c.turn
        || row["toolCallId"] != p.tool_call_id
        || row["capabilityId"] != p.capability_id
        || row["operationArgsDigest"] != p.args_digest
        || row["argsDigest"] != digest
        || !row["approvalId"].as_str().is_some_and(|s| !s.is_empty())
    {
        return Err(Error::Fenced);
    }
    Ok((p.dispatch_id.clone(), digest))
}

impl MatterKernelV10 {
    pub fn open_secondary_read(&mut self, c: ForegroundExecution, row: &Value) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (dispatch, digest) = identity(&tx, c, row)?;
        one(tx.execute("INSERT INTO secondary_read_approvals(workspace_id,bot_id,logical_conversation_id,generation,attempt_id,turn_id,tool_call_id,dispatch_id,scope_digest,approval_id,host_owner,writer_generation,lease_epoch,phase)
          SELECT ?,?,?,?,?,?,?,?,?,?,?,?,?,'open' WHERE EXISTS(SELECT 1 FROM turn_attempts WHERE attempt_id=? AND attempt_kind='foreground')
          AND NOT EXISTS(SELECT 1 FROM foreground_approvals WHERE approval_id=?)",params![c.fence.workspace,c.bot,c.logical,c.generation,c.attempt,c.turn,row["toolCallId"].as_str(),dispatch,digest,row["approvalId"].as_str(),c.fence.owner,c.fence.generation,c.lease_generation,c.attempt,row["approvalId"].as_str()])?)?;
        tx.commit()?;
        Ok(())
    }
    pub fn consume_secondary_read(
        &mut self,
        c: ForegroundExecution,
        row: &Value,
        approved: bool,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (dispatch, digest) = identity(&tx, c, row)?;
        one(tx.execute("UPDATE secondary_read_approvals SET phase=? WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=? AND generation=? AND attempt_id=? AND turn_id=? AND tool_call_id=? AND dispatch_id=? AND scope_digest=? AND approval_id=? AND host_owner=? AND writer_generation=? AND lease_epoch=? AND phase='open'",
          params![if approved{"approved"}else{"denied"},c.fence.workspace,c.bot,c.logical,c.generation,c.attempt,c.turn,row["toolCallId"].as_str(),dispatch,digest,row["approvalId"].as_str(),c.fence.owner,c.fence.generation,c.lease_generation])?)?;
        tx.commit()?;
        Ok(())
    }
}
pub(super) fn revoke(db: &Connection, w: &str, now: i64) -> Result<()> {
    let ids=db.prepare("UPDATE turn_attempts SET state='effect_unknown',lease_until=NULL,lease_owner=NULL,retryable=0,version=version+1,updated_at=? WHERE state='running' AND attempt_id IN (SELECT attempt_id FROM secondary_read_approvals WHERE workspace_id=?2 AND phase IN ('open','approved','denied') UNION ALL SELECT attempt_id FROM external_protocol_approvals WHERE workspace_id=?2 AND phase IN ('open','approved','denied')) RETURNING attempt_id")?.query_map(params![now,w],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        external_exit::diagnose_unknown(
            db,
            &id,
            peer_protocol::projection::CauseCode::ApprovalUnreconciled,
        )?;
    }
    Ok(())
}
