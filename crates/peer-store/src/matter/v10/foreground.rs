//! Fenced foreground context epochs. Conversation sequence numbers never reset.
use super::*;
use peer_protocol::runtime_harness::{
    ContextHandoffPack, LockedConversationRuntime, RuntimeBinding,
};

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenRuntime {
    pub locked: LockedConversationRuntime,
    pub binding: RuntimeBinding,
    pub pack: Option<ContextHandoffPack>,
}
#[derive(Debug, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForegroundHead {
    pub revision: i64,
    pub next_seq: i64,
    pub generation: i64,
    pub first_seq: i64,
    pub boundary_id: Option<String>,
    pub runtime: Option<FrozenRuntime>,
    pub created_at: Option<i64>,
}
pub(super) fn head(db: &Connection, w: &str, bot: &str, l: &str) -> Result<ForegroundHead> {
    let (mut h, raw,first) = db.query_row(
        "SELECT l.revision,coalesce(b.generation,0),coalesce(b.first_seq,1),
      b.boundary_id,b.created_at,b.runtime_json,l.next_seq,
      (SELECT i.binding_json FROM input_admissions i JOIN timeline_outbox t ON t.deterministic_message_id=i.input_ref
       WHERE i.logical_conversation_id=l.logical_conversation_id AND t.target_logical_conversation_id=l.logical_conversation_id
        AND i.generation=coalesce(b.generation,0) AND i.binding_json IS NOT NULL
        AND json_type(t.payload_json,'$.matterId') IS NULL ORDER BY t.seq LIMIT 1)
       FROM logical_conversations l
      LEFT JOIN foreground_boundaries b USING(logical_conversation_id)
      WHERE l.workspace_id=? AND l.bot_id=? AND l.logical_conversation_id=?
      ORDER BY b.generation DESC LIMIT 1",
        params![w, bot, l],
        |r| {
            Ok((
                ForegroundHead {
                    revision: r.get(0)?,
                    next_seq: r.get(6)?,
                    generation: r.get(1)?,
                    first_seq: r.get(2)?,
                    boundary_id: r.get(3)?,
                    created_at: r.get(4)?,
                    runtime: None,
                },
                r.get::<_, Option<String>>(5)?,r.get::<_, Option<String>>(7)?,
            ))
        },
    )?;
    h.runtime = raw.map(|s| serde_json::from_str(&s)).transpose()?;
    if h.runtime.is_none()
        && let Some(raw) = first
    {
        let a: InputAdmission = serde_json::from_str(&raw)?;
        if a.bot != bot || a.generation != h.generation {
            return Err(Error::Corrupt);
        }
        h.runtime = Some(FrozenRuntime {
            locked: a.locked,
            binding: a.binding,
            pack: None,
        });
    }
    Ok(h)
}
impl MatterKernelV10 {
    pub fn foreground_head(&self, w: &str, bot: &str, l: &str) -> Result<ForegroundHead> {
        head(&self.db, w, bot, l)
    }
    /// The only cross-generation context admitted after a handoff is the
    /// validated pack on the first ordinary input's original execution.
    pub fn first_handoff_pack(&self, c: ForegroundExecution) -> Result<Option<ContextHandoffPack>> {
        let tx = self.db.unchecked_transaction()?;
        c.check(&tx, false)?;
        let first=tx.query_row("SELECT i.original_attempt_id FROM input_admissions i JOIN timeline_outbox o
            ON o.deterministic_message_id=i.input_ref AND o.target_logical_conversation_id=i.logical_conversation_id
            WHERE i.logical_conversation_id=? AND i.generation=? AND json_type(o.payload_json,'$.matterId') IS NULL
            AND i.binding_json->>'bot'=? ORDER BY o.seq LIMIT 1",params![c.logical,c.generation,c.bot],|r|r.get::<_,String>(0)).optional()?;
        if first.as_deref() != Some(c.attempt) {
            return Ok(None);
        }
        Ok(head(&tx, c.fence.workspace, c.bot, c.logical)?
            .runtime
            .and_then(|r| r.pack))
    }
    pub fn foreground_receipt(
        &self,
        op: Operation,
        bot: &str,
        l: &str,
        digest: &str,
    ) -> Result<Option<ForegroundHead>> {
        op.fence.check(&self.db)?;
        let row=self.db.query_row("SELECT b.request_digest,m.receipt_json FROM foreground_boundaries b
            JOIN logical_conversations l USING(logical_conversation_id) JOIN matter_idempotency m ON m.scope=l.workspace_id
            WHERE l.workspace_id=? AND l.bot_id=? AND l.logical_conversation_id=? AND b.operation_key=? AND m.operation_id=?",
            params![op.fence.workspace,bot,l,op.scoped(),op.key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?;
        let Some((key, json)) = row else {
            return Ok(None);
        };
        if key != digest {
            return Err(Error::OperationConflict);
        }
        Ok(Some(serde_json::from_str(
            &serde_json::from_str::<String>(&json)?,
        )?))
    }
    /// A stale preview, an unconfirmed tool effect or any live input blocks rotation.
    pub fn rotate_foreground(
        &mut self,
        op: Operation,
        bot: &str,
        l: &str,
        expected: i64,
        digest: &str,
        target: Option<&FrozenRuntime>,
    ) -> Result<ForegroundHead> {
        self.rotate_checked(op, bot, l, expected, digest, target, None)
    }
    pub fn commit_handoff(
        &mut self,
        op: Operation,
        bot: &str,
        l: &str,
        digest: &str,
        target: &FrozenRuntime,
        snapshot: &HandoffQueue,
    ) -> Result<ForegroundHead> {
        if target.pack.is_none() {
            return Err(Error::Invalid);
        }
        self.rotate_checked(
            op,
            bot,
            l,
            snapshot.revision,
            digest,
            Some(target),
            Some(snapshot),
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn rotate_checked(
        &mut self,
        op: Operation,
        bot: &str,
        l: &str,
        expected: i64,
        digest: &str,
        target: Option<&FrozenRuntime>,
        snapshot: Option<&HandoffQueue>,
    ) -> Result<ForegroundHead> {
        let w = op.fence.workspace;
        if digest.is_empty() {
            return Err(Error::Invalid);
        }
        let receipt=self.write_tx(op,"rotate_foreground",None,(bot,l,expected,digest,target,snapshot),|db|{
            let mut old=head(db,w,bot,l)?;
            if old.revision!=expected {return Err(Error::Conflict)}
            let current=handoff::inspect(db,l,&old)?;
            if !current.blockers.is_empty() || match snapshot {
                Some(s)=>s!=&current,
                None=>!current.discardable.is_empty(),
            } {return Err(Error::Conflict)}
            for (id,version) in &current.discardable {
                one(db.execute("UPDATE turn_attempts SET state='cancelled',version=version+1,updated_at=?
                    WHERE logical_conversation_id=? AND attempt_id=? AND version=? AND state='queued'",
                    params![op.fence.now,l,id,version])?)?;
            }
            let reason=match target{
                Some(t) if t.pack.is_some()=>"handoff",
                Some(_)=>"admission",
                None=>{
                    if let Some(runtime)=&mut old.runtime{
                        runtime.pack=None;
                        runtime.locked.handoff_origin=None;
                    }
                    "reset"
                }
            };
            let at=crate::lease::stamp(op.fence.now).map_err(|_|Error::Invalid)?;
            let boundary=v10_timeline::enqueue(db,op.fence,l,"boundary",&op.scoped(),reason,
               &json!({"kind":peer_protocol::CONTEXT_BOUNDARY_KIND,"createdAt":at,"generation":old.generation+1,"reason":reason}))?;
            let runtime=target.or(old.runtime.as_ref()).map(serde_json::to_string).transpose()?;
            db.execute("INSERT INTO foreground_boundaries(logical_conversation_id,generation,boundary_id,first_seq,
                reason,runtime_json,operation_key,request_digest,created_at) VALUES(?,?,?,?,?,?,?,?,?)",
                params![l,old.generation+1,boundary,old.next_seq+1,reason,runtime,op.scoped(),digest,op.fence.now])?;
            // The continuation is stored only once. Receipts carry the target identity.
            let mut receipt=head(db,w,bot,l)?;
            if let Some(r)=&mut receipt.runtime{r.pack=None;}
            Ok(serde_json::to_string(&receipt)?)
        })?;
        Ok(serde_json::from_str(&receipt)?)
    }
}
