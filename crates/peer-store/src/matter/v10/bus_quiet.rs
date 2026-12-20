//! A delivery owns its private transcript. The main conversation can only
//! dereference an opaque ID into a verified, bounded summary.
use super::*;
use crate::{ConversationStore, bot_bus_store::BotBusStore};

fn committed(home: &Path, w: &str, l: &str, child: &str, turn: &str) -> Result<Value> {
    let store = ConversationStore::new(home);
    let meta = store
        .read_metadata(child)
        .map_err(|_| Error::Corrupt)?
        .metadata
        .ok_or(Error::Corrupt)?;
    if meta["workspaceId"] != w
        || meta["role"] != "bus_delivery"
        || meta["parentConversationId"] != l
    {
        return Err(Error::Fenced);
    }
    let snap = store
        .read_committed_message(child, turn)
        .map_err(|_| Error::Corrupt)?;
    let mut rows = snap.history.messages;
    if rows.len() != 1
        || rows[0]["kind"] != "agent_turn"
        || rows[0]["id"] != turn
        || rows[0]["turnId"] != turn
        || rows[0]["quietSummary"]["triggerKind"] != "bot_bus_mail"
    {
        return Err(Error::Corrupt);
    }
    Ok(rows.remove(0))
}

impl MatterKernelV10 {
    pub fn index_bus_quiet(
        &mut self,
        f: Fence,
        bot: &str,
        l: &str,
        child: &str,
        turn: &str,
        batch: &[String],
    ) -> Result<()> {
        f.check(&self.db)?;
        let result = self.register_bus_quiet(f, bot, l, child, turn, batch);
        if result.is_err() {
            let tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let f = Fence {
                now: chrono::Utc::now().timestamp_millis(),
                ..f
            };
            f.check(&tx)?;
            one(tx.execute("UPDATE logical_conversations SET quiet_incomplete=1 WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=?",params![f.workspace,bot,l])?)?;
            f.advance(&tx)?;
            tx.commit()?;
        }
        result
    }
    fn register_bus_quiet(
        &mut self,
        f: Fence,
        bot: &str,
        l: &str,
        child: &str,
        turn: &str,
        batch: &[String],
    ) -> Result<()> {
        let home = self.root.parent().ok_or(Error::Invalid)?;
        let mut ids = batch.to_vec();
        ids.sort();
        let digest = hash(&serde_json::to_vec(&ids)?);
        let row = committed(home, f.workspace, l, child, turn)?;
        let turn_digest = hash(&serde_json::to_vec(&row)?);
        let at =
            chrono::DateTime::parse_from_rfc3339(row["createdAt"].as_str().ok_or(Error::Invalid)?)
                .map_err(|_| Error::Invalid)?
                .timestamp_millis();
        if row["causalMailId"]
            .as_str()
            .is_some_and(|id| ids.len() != 1 || id != ids[0])
            || ids.is_empty()
        {
            return Err(Error::Fenced);
        }
        let refs = row["quietSummary"]["triggerRefs"]
            .as_array()
            .ok_or(Error::Corrupt)?;
        if !refs
            .iter()
            .filter_map(|r| r.as_str()?.strip_prefix("mail:"))
            .all(|id| ids.iter().any(|i| i == id))
            || !refs
                .iter()
                .any(|r| r.as_str().is_some_and(|s| s.starts_with("mail:")))
        {
            return Err(Error::Fenced);
        }
        if self.db.prepare("SELECT 1 FROM bus_quiet_sources WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=? AND batch_digest=? AND child_id=? AND private_turn=? AND turn_digest=?")?
            .exists(params![f.workspace,bot,l,digest,child,turn,turn_digest])? {return Ok(())}
        let bus = BotBusStore::open_reader(home)
            .map_err(|_| Error::Corrupt)?
            .ok_or(Error::Fenced)?;
        if !bus
            .owns_delivery_batch(f.workspace, child, &ids)
            .map_err(|_| Error::Corrupt)?
        {
            return Err(Error::Fenced);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let f = Fence {
            now: chrono::Utc::now().timestamp_millis(),
            ..f
        };
        f.check(&tx)?;
        foreground::head(&tx, f.workspace, bot, l)?;
        let inserted=tx.execute("INSERT INTO bus_quiet_sources VALUES(?,?,?,?,?,?,?, ?,?) ON CONFLICT(logical_conversation_id,batch_digest) DO NOTHING",
            params![f.workspace,bot,l,digest,child,turn,turn_digest,format!("quiet-{}",id()),at])?;
        if inserted==1 {f.advance(&tx)?;} else if !tx.prepare("SELECT 1 FROM bus_quiet_sources WHERE logical_conversation_id=? AND batch_digest=? AND child_id=? AND private_turn=? AND turn_digest=?")?
            .exists(params![l,digest,child,turn,turn_digest])?{return Err(Error::OperationConflict)}
        tx.commit()?;
        Ok(())
    }

    pub(super) fn bus_quiet_rows(
        &self,
        w: &str,
        b: &str,
        l: &str,
        public: Option<&str>,
    ) -> Result<Vec<Value>> {
        if self.db.prepare("SELECT 1 FROM logical_conversations WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=? AND quiet_incomplete=1")?.exists(params![w,b,l])?{return Err(Error::Unknown)}
        let mut q=self.db.prepare("SELECT child_id,private_turn,turn_digest,public_id FROM bus_quiet_sources WHERE workspace_id=?1 AND bot_id=?2 AND logical_conversation_id=?3 AND (?4 IS NULL OR public_id=?4) ORDER BY occurred_at DESC,public_id LIMIT 512")?;
        let mut rows = q.query(params![w, b, l, public])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            if super::super::erasure::archive_blocked(&self.root) {
                return Err(Error::Fenced);
            }
            let row = committed(
                self.root.parent().ok_or(Error::Invalid)?,
                w,
                l,
                &r.get::<_, String>(0)?,
                &r.get::<_, String>(1)?,
            )?;
            if hash(&serde_json::to_vec(&row)?) != r.get::<_, String>(2)? {
                return Err(Error::DigestConflict);
            }
            let public_id: String = r.get(3)?;
            let summary: peer_protocol::quiet_feed::QuietTurnSummary =
                serde_json::from_value(row["quietSummary"].clone())?;
            out.push(json!({"kind":"agent_turn","turnKind":"wake","turnId":public_id,"createdAt":row["createdAt"],"quietSummary":summary,"causalMailId":row["causalMailId"]}));
        }
        Ok(out)
    }
}
