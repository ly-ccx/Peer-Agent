//! Memory collection has its own acknowledgment and never schedules a turn.
use super::*;
use peer_protocol::memory::MemoryRef;

pub struct MemoryDelivery {
    pub matter: String,
    pub activity: String,
    pub payload: Value,
    pub refs: Vec<MemoryRef>,
}
impl MatterKernelV10 {
    pub fn pending_memory_deliveries(
        &self,
        fence: Fence,
        bot: &str,
    ) -> Result<Vec<MemoryDelivery>> {
        let tx = self.db.unchecked_transaction()?;
        fence.check(&tx)?;
        let read = super::super::MatterRead {
            db: &tx,
            scope: fence.workspace,
            version: 10,
        };
        let mut stmt=tx.prepare("SELECT c.matter_id,c.activity_id,c.payload_json FROM memory_delivery_candidates c
            JOIN matters m USING(matter_id) WHERE m.scope=? AND m.owner_bot_id=? AND c.state='pending'
            ORDER BY c.activity_id LIMIT 128")?;
        let mut rows = stmt.query(params![fence.workspace, bot])?;
        let mut pending = Vec::new();
        while let Some(row) = rows.next()? {
            let matter: String = row.get(0)?;
            let refs = read.memory_refs_for(&matter).map_err(|_| Error::Corrupt)?;
            pending.push(MemoryDelivery {
                matter,
                activity: row.get(1)?,
                payload: serde_json::from_str(&row.get::<_, String>(2)?)?,
                refs,
            });
        }
        Ok(pending)
    }
    pub fn acknowledge_memory_delivery(
        &mut self,
        fence: Fence,
        bot: &str,
        item: &MemoryDelivery,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        fence.check(&tx)?;
        one(tx.execute("UPDATE memory_delivery_candidates SET state='settled' WHERE activity_id=? AND matter_id=?
            AND state IN ('pending','settled') AND EXISTS (SELECT 1 FROM matters WHERE matter_id=? AND scope=? AND owner_bot_id=?)",
            params![item.activity,item.matter,item.matter,fence.workspace,bot])?)?;
        tx.commit()?;
        Ok(())
    }
}
