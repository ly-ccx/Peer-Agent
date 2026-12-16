//! The external process is already running. A permission challenge owns the same
//! foreground slot until its single decision and the matching tool result.
use super::*;
use peer_protocol::{
    ConversationDispatchPhase, ConversationExecutionPhase, runtime_harness::RuntimeKind,
};

fn identity(
    db: &Connection,
    c: ForegroundExecution,
    row: &Value,
) -> Result<(&'static str, String, String, String)> {
    c.check(db, false)?;
    let (_, run) = foreground_state::state(db, c)?.ok_or(Error::Fenced)?;
    let [p] = run.pending_tools.as_slice() else {
        return Err(Error::Fenced);
    };
    let raw:String=db.query_row("SELECT i.binding_json FROM input_admissions i JOIN turn_attempts a USING(logical_conversation_id,input_id)
       WHERE a.attempt_id=? AND a.attempt_kind='foreground' AND i.generation=? AND i.logical_conversation_id=? AND i.input_ref=a.input_ref",
       params![c.attempt,c.generation,c.logical],|r|r.get(0))?;
    let admission: InputAdmission = serde_json::from_str(&raw)?;
    let (protocol, prefix) = match admission.binding.kind {
        RuntimeKind::Acp => ("acp", "acp-"),
        RuntimeKind::Codex => ("codex", "codex-"),
        _ => return Err(Error::Fenced),
    };
    let key = p
        .tool_call_id
        .strip_prefix(prefix)
        .filter(|k| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(Error::Fenced)?;
    if admission.bot!=c.bot || admission.generation!=c.generation || admission.locked.kind!=admission.binding.kind
        || !run.valid() || run.phase!=ConversationExecutionPhase::Active || run.identity.stream_id!=c.turn || run.identity.conversation_id!=c.logical
        || p.phase!=ConversationDispatchPhase::Prepared || p.admission.as_ref().is_none_or(|a|a.workspace_id!=c.fence.workspace || row["policyRevision"]!=a.policy_revision)
        || row["state"]!="open" || row["workspaceId"]!=c.fence.workspace || row["conversationId"]!=c.logical || row["turnId"]!=c.turn
        || row["toolCallId"]!=p.tool_call_id || row["capabilityId"]!=p.capability_id || row["operationArgsDigest"]!=p.args_digest
        || row["argsDigest"]!=p.args_digest || !row["approvalId"].as_str().is_some_and(|s| !s.is_empty())
        || !db.prepare("SELECT 1 FROM foreground_execution_records WHERE attempt_id=? AND turn_id=? AND record_id='launch:'||turn_id AND record_json->>'externalLaunchAuthorized'=1")?.exists(params![c.attempt,c.turn])? {
        return Err(Error::Fenced)
    }
    Ok((
        protocol,
        format!("{protocol}:{key}"),
        hash(raw.as_bytes()),
        hash(&serde_json::to_vec(&(
            &p.capability_id,
            &p.args_digest,
            &row["approvalScope"],
            &row["policyRevision"],
        ))?),
    ))
}

impl MatterKernelV10 {
    pub fn external_permission(
        &mut self,
        c: ForegroundExecution,
        row: &Value,
        decision: Option<bool>,
        authorize: impl FnOnce() -> bool,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        c.check(&tx, false)?;
        let result = (|| -> Result<()> {
            let (protocol, request, binding, scope) = identity(&tx, c, row)?;
            if !authorize() {
                return Err(Error::Fenced);
            }
            let args = params![
                c.fence.workspace,
                c.bot,
                c.logical,
                c.generation,
                c.attempt,
                c.turn,
                request,
                binding,
                scope,
                row["approvalId"].as_str(),
                c.fence.owner,
                c.fence.generation,
                c.lease_generation,
                decision,
                protocol
            ];
            if decision.is_none() {
                one(tx.execute("INSERT INTO external_protocol_approvals(workspace_id,bot_id,logical_conversation_id,generation,attempt_id,turn_id,request_digest,binding_digest,scope_digest,approval_id,host_owner,writer_generation,lease_epoch,phase,protocol)
              SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,'open',?15 WHERE ?14 IS NULL
              AND NOT EXISTS(SELECT 1 FROM foreground_approvals WHERE approval_id=?10 OR attempt_id=?5)
              AND NOT EXISTS(SELECT 1 FROM secondary_read_approvals WHERE approval_id=?10 OR attempt_id=?5)",args)?)?;
            } else {
                one(tx.execute("UPDATE external_protocol_approvals SET phase=CASE WHEN ?14 THEN 'approved' ELSE 'denied' END WHERE workspace_id=?1 AND bot_id=?2 AND logical_conversation_id=?3 AND generation=?4 AND attempt_id=?5 AND turn_id=?6 AND request_digest=?7 AND binding_digest=?8 AND scope_digest=?9 AND approval_id=?10 AND host_owner=?11 AND writer_generation=?12 AND lease_epoch=?13 AND protocol=?15 AND phase='open'",args)?)?;
            }
            Ok(())
        })();
        if result.is_err() {
            // A malformed/duplicate response cannot be redeemed later, even
            // if the driver is interrupted before reporting a terminal frame.
            one(tx.execute("UPDATE turn_attempts SET state='effect_unknown',retryable=0,lease_owner=NULL,lease_until=NULL,version=version+1,updated_at=? WHERE attempt_id=? AND state='running' AND model_turn_id=? AND lease_generation=? AND EXISTS(SELECT 1 FROM input_admissions i WHERE i.logical_conversation_id=turn_attempts.logical_conversation_id AND i.input_id=turn_attempts.input_id AND i.binding_json->>'$.binding.kind' IN ('acp','codex'))",params![c.fence.now,c.attempt,c.turn,c.lease_generation])?)?;
        }
        tx.commit()?;
        result
    }
}
