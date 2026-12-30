//! A Classic child can discharge only the input which actually delegated it.
//! Keep the association private. Both attempts reference the same public reply.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

fn inspect(
    root: &Path,
    c: ForegroundExecution,
    sid: &str,
    plan: &str,
    anchor: &str,
    alias: &str,
) -> Result<(String, i64, Value)> {
    let home = root.parent().ok_or(Error::Invalid)?;
    let p = crate::GoalStore::new(home)
        .read_plan_snapshot(plan)
        .map_err(|_| Error::Corrupt)?
        .ok_or(Error::Fenced)?;
    let o = &p["delegationOrigin"];
    let worker = p["conversationId"].as_str().ok_or(Error::Invalid)?;
    let meta = crate::ConversationStore::new(home)
        .read_metadata(worker)
        .map_err(|_| Error::Corrupt)?
        .metadata
        .ok_or(Error::Fenced)?;
    // conversationId is the independent work_session. A Classic runner can
    // create its own execution transcript after promotion (workerConversationId).
    if worker != sid
        || o["sessionId"] != sid
        || !o["matterId"].is_null()
        || !p["matterId"].is_null()
        || o["workspaceId"] != c.fence.workspace
        || o["parentConversationId"] != c.logical
        || !o["anchorMessageIds"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == anchor || id == alias))
        || meta["role"] != "work_session"
        || meta["workspaceId"] != c.fence.workspace
        || meta["parentConversationId"] != c.logical
    {
        return Err(Error::Fenced);
    }
    let epoch = match &o["followUpEpoch"] {
        Value::Null => 0,
        v => v.as_i64().ok_or(Error::Fenced)?,
    };
    Ok((worker.into(), epoch, p))
}

fn prove(
    db: &Connection,
    root: &Path,
    c: ForegroundExecution,
    count: usize,
    ids: &[String],
) -> Result<()> {
    if ids.is_empty() || !foreground_state::stopped(db, c)? {
        return Err(Error::Fenced);
    }
    let (input,anchor,raw,digest):(String,String,String,String)=db.query_row("SELECT a.input_id,a.input_ref,r.record_json,r.digest FROM turn_attempts a
      JOIN foreground_execution_records r ON r.attempt_id=a.attempt_id AND r.turn_id=a.model_turn_id AND r.record_id=r.turn_id
      JOIN timeline_outbox t ON t.deterministic_message_id=a.input_ref AND t.target_logical_conversation_id=a.logical_conversation_id
      WHERE a.attempt_id=? AND a.attempt_kind='foreground' AND json_type(t.payload_json,'$.matterId') IS NULL AND r.generation=?",
      params![c.attempt,c.generation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    let m: Value = serde_json::from_str(&raw)?;
    if hash(raw.as_bytes()) != digest
        || m["kind"] != "agent_turn"
        || m["turnId"] != c.turn
        || m["turnKind"] != "user"
        || m["userInputs"] != json!([anchor])
        || m["meta"]["waitingChildren"] != json!(ids)
    {
        return Err(Error::Fenced);
    }
    let mut calls = BTreeSet::new();
    let mut evidence = BTreeSet::new();
    let mut plans = BTreeMap::new();
    let mut waited = false;
    for round in m["rounds"].as_array().ok_or(Error::Invalid)? {
        for call in round["toolCalls"].as_array().into_iter().flatten() {
            if waited
                || !calls.insert(
                    call["toolCallId"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .ok_or(Error::Invalid)?,
                )
                || !evidence.insert(
                    call["evidenceRef"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .ok_or(Error::Invalid)?,
                )
                || call["effectStatus"] != "success"
                || call["dispatchOutcome"] == "unknown"
            {
                return Err(Error::Fenced);
            }
            let result = &call["result"];
            match call["capabilityId"].as_str() {
                Some("local.delegation.spawn_session") if result["ok"] == true => {
                    if plans
                        .insert(
                            result["sessionId"].as_str().ok_or(Error::Invalid)?,
                            result["planId"].as_str().ok_or(Error::Invalid)?,
                        )
                        .is_some()
                    {
                        return Err(Error::Fenced);
                    }
                }
                Some("local.delegation.wait_for_sessions")
                    if result["ok"] == true && result["waiting"] == json!(ids) =>
                {
                    waited = true
                }
                Some(
                    "local.file.read"
                    | "local.file.list"
                    | "local.delegation.get_session"
                    | "local.objective.list",
                ) => (),
                _ => return Err(Error::Fenced),
            }
        }
    }
    if calls.len() != count || !waited || plans.len() != ids.len() {
        return Err(Error::Fenced);
    }
    for id in ids {
        let plan = plans.remove(id.as_str()).ok_or(Error::Fenced)?;
        let (worker, epoch, _) = inspect(root, c, id, plan, &anchor, &format!("input-{input}"))?;
        one(db.execute(
            "INSERT INTO foreground_children VALUES(?,?,?,?,?,?,?,?)",
            params![
                c.logical,
                input,
                c.attempt,
                c.generation,
                id,
                epoch,
                worker,
                plan
            ],
        )?)?;
    }
    Ok(())
}

impl MatterKernelV10 {
    pub fn wait_for_children(
        &mut self,
        c: ForegroundExecution,
        count: usize,
        ids: &[String],
    ) -> Result<()> {
        self.wait_for_children_with_end(c, count, ids, None)
    }

    pub fn wait_for_children_with_end(
        &mut self,
        c: ForegroundExecution,
        count: usize,
        ids: &[String],
        end: Option<&mut MainChatEnd>,
    ) -> Result<()> {
        let mut tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        c.check(&tx, false)?;
        let mut proof = tx.savepoint()?;
        let ok = prove(&proof, &self.root, c, count, ids).is_ok();
        if !ok {
            proof.rollback()?;
        }
        // ROLLBACK TO leaves the savepoint open. Require RELEASE to succeed
        // before recording either result in the original outer transaction.
        proof.commit()?;
        if tx.is_autocommit() {
            return Err(Error::Unknown);
        }
        one(tx.execute("UPDATE turn_attempts SET state=?,version=version+1,lease_owner=NULL,lease_until=NULL,updated_at=? WHERE attempt_id=? AND state='running' AND timeline_message_id IS NULL",params![if ok{"waiting_children"}else{"effect_unknown"},c.fence.now,c.attempt])?)?;
        if !ok {
            external_exit::diagnose_unknown(
                &tx,
                c.attempt,
                peer_protocol::projection::CauseCode::ExecutionInterrupted,
            )?;
        }
        main_chat_end::commit(tx, c, end)?;
        if ok { Ok(()) } else { Err(Error::Unknown) }
    }
}

pub(super) fn authorize(
    tx: &Connection,
    root: &Path,
    c: ForegroundExecution,
    m: &mut Value,
) -> Result<()> {
    let mut anchors = BTreeSet::new();
    for key in m["replyTo"].as_array().into_iter().flatten() {
        let key = key.as_str().ok_or(Error::Invalid)?;
        let row=tx.query_row("SELECT a.attempt_id,a.input_id,a.input_ref FROM turn_attempts a
          WHERE a.logical_conversation_id=?1 AND a.state='waiting_children' AND ?2 IN (a.input_id,a.input_ref,'input-'||a.input_id)",
          params![c.logical,key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()?;
        let Some((parent, input, anchor)) = row else {
            // A failure notice may cite a previously acknowledged Classic
            // delegation. It must not settle any attempt or claim a new answer.
            if m["meta"]["fallback"]==true && m["meta"]["sessionStates"].as_array().is_some_and(|states|!states.is_empty() && states.iter().all(|s|s["status"]=="failed"))
              && let Some(anchor)=tx.query_row("SELECT a.input_ref FROM turn_attempts a JOIN input_admissions i USING(logical_conversation_id,input_id)
                JOIN timeline_outbox o ON o.target_logical_conversation_id=a.logical_conversation_id AND o.deterministic_message_id=a.input_ref
                WHERE a.logical_conversation_id=?1 AND i.generation=?2 AND a.state='answered' AND a.attempt_kind='foreground' AND a.input_ref=?3
                AND o.entity_kind='input' AND json_type(o.payload_json,'$.matterId') IS NULL",params![c.logical,c.generation,key],|r|r.get::<_,String>(0)).optional()? {
                anchors.insert(anchor);
            }
            continue;
        };
        let mut stmt=tx.prepare("SELECT session_id,epoch,worker_id,plan_id FROM foreground_children WHERE attempt_id=? AND generation=? AND logical_conversation_id=?")?;
        let mut rows = stmt.query(params![parent, c.generation, c.logical])?;
        let mut found = false;
        while let Some(r) = rows.next()? {
            let sid = r.get::<_, String>(0)?;
            let (worker, epoch, p) = inspect(
                root,
                c,
                &sid,
                &r.get::<_, String>(3)?,
                &anchor,
                &format!("input-{input}"),
            )?;
            if worker != r.get::<_, String>(2)?
                || epoch != r.get::<_, i64>(1)?
                || !m["meta"]["sessionStates"].as_array().is_some_and(|states| {
                    states.iter().any(|s| {
                        s["sessionId"] == sid
                            && matches!(s["status"].as_str(), Some("result_ready" | "completed"))
                            && s["sourceRevision"].is_string()
                            && s["sourceRevision"] == p["updatedAt"]
                    })
                })
            {
                return Err(Error::EvidenceConflict);
            }
            found = true;
        }
        if !found || !anchors.insert(anchor) {
            return Err(Error::Conflict);
        }
        let message = deterministic_message_id(
            c.fence.workspace,
            c.bot,
            c.logical,
            "attempt",
            c.attempt,
            "answer",
        );
        one(tx.execute(
            "INSERT INTO child_replies VALUES(?,?,?)",
            params![parent, c.attempt, message],
        )?)?;
    }
    m["replyTo"] = json!(anchors);
    Ok(())
}

pub(super) fn finish(tx: &Connection, c: ForegroundExecution) -> Result<()> {
    let n: i64 = tx.query_row(
        "SELECT count(*) FROM child_replies WHERE background=?",
        [c.attempt],
        |r| r.get(0),
    )?;
    if n>0 && tx.execute("UPDATE turn_attempts SET state='answered',timeline_message_id=b.timeline_message_id,version=turn_attempts.version+1,updated_at=?1
      FROM child_replies cr JOIN turn_attempts b ON b.attempt_id=cr.background AND cr.message_id=b.timeline_message_id
      WHERE cr.background=?2 AND cr.parent=turn_attempts.attempt_id AND turn_attempts.state='waiting_children'
      AND turn_attempts.logical_conversation_id=?3 AND turn_attempts.timeline_message_id IS NULL",params![c.fence.now,c.attempt,c.logical])? as i64!=n{return Err(Error::Fenced)}
    Ok(())
}
