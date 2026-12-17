//! Reuse one admitted connection for the lifetime of the host heartbeat loop.
//! Only renew an existing idle writer. Acquisition and recovery stay on the
//! full path, as do any external commits, pending inputs or Matter work.
use super::*;
use crate::sqlite_file::SqliteFile;

pub struct WorkspaceHeartbeat {
    kernel: MatterKernelV10,
    identity: SqliteFile,
    version: i64,
}

impl WorkspaceHeartbeat {
    pub fn open(home: &Path) -> Result<Self> {
        let path = super::super::MatterStore::new(home)
            .admitted_path()
            .map_err(|_| Error::Invalid)?;
        let identity = SqliteFile::existing(&path).map_err(|_| Error::Invalid)?;
        let kernel = MatterKernelV10::open_live(home)?;
        identity.check_current().map_err(|_| Error::Fenced)?;
        let version = kernel
            .db
            .pragma_query_value(None, "data_version", |r| r.get(0))?;
        Ok(Self {
            kernel,
            identity,
            version,
        })
    }

    pub fn renew_idle(
        &mut self,
        home: &Path,
        workspace: &str,
        bot: &str,
        owner: &str,
        now: i64,
    ) -> Result<bool> {
        let path = super::super::MatterStore::new(home)
            .admitted_path()
            .map_err(|_| Error::Invalid)?;
        if path.parent() != Some(self.kernel.root.canonicalize()?.as_path()) {
            return Err(Error::Fenced);
        }
        self.identity.check_current().map_err(|_| Error::Fenced)?;
        let tx = self
            .kernel
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        version(&tx)?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        if tx.pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))? != self.version {
            return Err(Error::Fenced);
        }
        let idle = tx.prepare_cached("SELECT 1 FROM logical_conversations c
            WHERE c.workspace_id=?1 AND c.bot_id=?2
            AND NOT EXISTS (SELECT 1 FROM matters WHERE scope=?1)
            AND NOT EXISTS (SELECT 1 FROM turn_attempts WHERE logical_conversation_id=c.logical_conversation_id
                AND state IN ('queued','preparing','running','parked','suspended','waiting_children'))
            AND NOT EXISTS (SELECT 1 FROM timeline_outbox WHERE target_logical_conversation_id=c.logical_conversation_id AND state!='acked')")?
            .exists(params![workspace,bot])?;
        if !idle {
            return Ok(false);
        }
        let updated = tx
            .prepare_cached(
                "UPDATE workspace_writer SET lease_until=?1
             WHERE workspace_id=?2 AND owner=?3 AND mode='active' AND lease_until>?4",
            )?
            .execute(params![
                now.checked_add(15000).ok_or(Error::Invalid)?,
                workspace,
                owner,
                now
            ])?;
        self.identity.check_current().map_err(|_| Error::Fenced)?;
        tx.commit()?;
        Ok(updated == 1)
    }
}

impl MatterKernelV10 {
    /// A workspace without Matters cannot have a handoff or a control intent
    /// in the compatibility views. Delivery reconciliation is independent.
    pub fn has_workspace_matters(&self, workspace: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached("SELECT 1 FROM matters WHERE scope=?1")?
            .exists([workspace])?)
    }
}
