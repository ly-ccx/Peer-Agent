//! Reuse one admitted connection for the lifetime of the host heartbeat loop.
//! Only renew an existing idle writer. Acquisition and recovery stay on the
//! full path, as do any external commits, pending inputs or Matter work.
use super::*;
use crate::sqlite_file::SqliteFile;
use std::collections::BTreeSet;

pub struct WorkspaceHeartbeat {
    kernel: MatterKernelV10,
    identity: SqliteFile,
    version: i64,
    idle: BTreeSet<(String, String)>,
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
            idle: Default::default(),
        })
    }

    /// Idle lease renewal alone does not prove that terminal worktrees are clean.
    pub fn needs_matter_maintenance(&mut self, workspace: &str, bot: &str) -> Result<bool> {
        self.identity.check_current().map_err(|_| Error::Fenced)?;
        // Pin the same snapshot for data_version and the resource query. A
        // changed database or another logical owner still gets the full check.
        let tx = self.kernel.db.transaction()?;
        let proven = self.idle.contains(&(workspace.to_owned(), bot.to_owned()))
            && tx.pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))? == self.version;
        let needed = needs_maintenance(&tx, workspace, proven.then_some(bot))?;
        self.identity.check_current().map_err(|_| Error::Fenced)?;
        tx.commit()?;
        Ok(needed)
    }

    pub fn renew_idle(
        &mut self,
        home: &Path,
        workspace: &str,
        bot: &str,
        owner: &str,
        now: i64,
    ) -> Result<bool> {
        Ok(self
            .renew_idle_batch(home, &[(workspace, bot)], owner, now)?
            .contains(workspace))
    }

    /// Renew only the idle subset. Snapshot or identity failure aborts the whole transaction.
    pub fn renew_idle_batch(
        &mut self,
        home: &Path,
        candidates: &[(&str, &str)],
        owner: &str,
        now: i64,
    ) -> Result<BTreeSet<String>> {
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
        // Only lease renewals use this connection. An external commit fences
        // this entire snapshot before any previously proven scope is reused.
        let until = now.checked_add(15000).ok_or(Error::Invalid)?;
        let mut renewed = BTreeSet::new();
        {
            let mut idle = tx.prepare_cached(concat!(
                "SELECT 1 FROM logical_conversations c WHERE c.workspace_id=?1 AND c.bot_id=?2 AND ",
                include_str!("idle.sql")
            ))?;
            let mut renew = tx.prepare_cached(
                "UPDATE workspace_writer SET lease_until=?1
                 WHERE workspace_id=?2 AND owner=?3 AND mode='active' AND lease_until>?4",
            )?;
            for &(workspace, bot) in candidates {
                let key = (workspace.to_owned(), bot.to_owned());
                if !self.idle.contains(&key) && !idle.exists(params![workspace, bot])? {
                    continue;
                }
                if renew.execute(params![until, workspace, owner, now])? == 1 {
                    self.idle.insert(key);
                    renewed.insert(workspace.to_owned());
                }
            }
        }
        self.identity.check_current().map_err(|_| Error::Fenced)?;
        tx.commit()?;
        Ok(renewed)
    }
}

impl MatterKernelV10 {
    /// Include terminal Matters with outstanding recovery or worktree cleanup.
    pub fn needs_matter_maintenance(&self, workspace: &str) -> Result<bool> {
        needs_maintenance(&self.db, workspace, None)
    }
}

fn needs_maintenance(
    db: &rusqlite::Connection,
    workspace: &str,
    idle_bot: Option<&str>,
) -> Result<bool> {
    Ok(db.prepare_cached(concat!(
        "SELECT 1 FROM logical_conversations c WHERE workspace_id=?1 AND (
            EXISTS (SELECT 1 FROM matter_runs r JOIN run_resources x USING(run_id) WHERE scope=?1 AND
                (x.worktree_cleanup_state IN ('live','claimed','blocked') OR
                 (x.worktree_cleanup_state='unknown' AND r.isolation='worktree')))
            OR CASE WHEN c.bot_id=?2 THEN 0 ELSE NOT (",include_str!("idle.sql"),") END)"
    ))?.exists(params![workspace,idle_bot])?)
}
