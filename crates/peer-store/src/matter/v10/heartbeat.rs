//! Reuse one admitted connection for the lifetime of the host heartbeat loop.
//! Only renew an existing idle writer. Acquisition and recovery stay on the
//! full path, as do any external commits, pending inputs or Matter work.
use super::*;
use crate::sqlite_file::SqliteFile;
use std::collections::{BTreeMap, BTreeSet};

pub struct WorkspaceHeartbeat {
    kernel: MatterKernelV10,
    identity: SqliteFile,
    version: i64,
    detail_version: i64,
    pending_only: BTreeSet<(String, String)>,
    idle: BTreeSet<(String, String)>,
    maintenance_detail: BTreeMap<(String, String), MaintenanceNeedDetail>,
    #[cfg(test)]
    detail_queries: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MaintenanceNeedDetail {
    pub has_business_work: bool,
    pub has_resource_work: bool,
    /// Connection-independent fingerprint `(projection_seq, rev_sum, state_mix)` populated
    /// when `!has_business_work && has_resource_work` so retained on-disk worktrees do not
    /// trigger 60s maintenance wake storms while any DB mutation invalidates immediately.
    pub resource_signature: (i64, i64, i64),
}

impl MaintenanceNeedDetail {
    pub fn any(self) -> bool {
        self.has_business_work || self.has_resource_work
    }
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
            detail_version: version,
            pending_only: Default::default(),
            idle: Default::default(),
            maintenance_detail: Default::default(),
            #[cfg(test)]
            detail_queries: 0,
        })
    }

    #[cfg(test)]
    pub(crate) fn detail_query_count(&self) -> usize {
        self.detail_queries
    }

    /// Idle lease renewal alone does not prove that terminal worktrees are clean.
    pub fn needs_matter_maintenance(&mut self, workspace: &str, bot: &str) -> Result<bool> {
        Ok(self.maintenance_need_detail(workspace, bot)?.any())
    }

    pub fn maintenance_need_detail(
        &mut self,
        workspace: &str,
        bot: &str,
    ) -> Result<MaintenanceNeedDetail> {
        self.identity.check_current().map_err(|_| Error::Fenced)?;
        // Pin the same snapshot for data_version and the resource query. A
        // changed database or another logical owner still gets the full check.
        // `detail_version` caches read-only maintenance details independently from
        // `self.version`, which remains exclusively owned by `open`/`renew_idle_batch`
        // to preserve ADR 163 lease-fencing guarantees.
        let tx = self.kernel.db.transaction()?;
        let current_version =
            tx.pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))?;
        let key = (workspace.to_owned(), bot.to_owned());
        if current_version == self.detail_version
            && let Some(&cached) = self.maintenance_detail.get(&key)
        {
            self.identity.check_current().map_err(|_| Error::Fenced)?;
            tx.commit()?;
            return Ok(cached);
        }
        let proven = current_version == self.version && self.idle.contains(&key);
        #[cfg(test)]
        {
            self.detail_queries += 1;
        }
        let detail = maintenance_need_detail_on_conn(&tx, workspace, proven.then_some(bot))?;
        self.identity.check_current().map_err(|_| Error::Fenced)?;
        tx.commit()?;
        if current_version != self.detail_version {
            self.maintenance_detail.clear();
            self.detail_version = current_version;
        }
        self.maintenance_detail.insert(key, detail);
        Ok(detail)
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
        self.renew_batch(home, candidates, owner, now, false)
    }

    /// The host also drives due work separately. Unstarted briefs without any
    /// attempt, wait, mailbox or delivery cannot require a foreground pump.
    /// Never reuse that weaker proof for the maintenance or idle contracts.
    pub fn renew_quiet_host_batch(
        &mut self,
        home: &Path,
        candidates: &[(&str, &str)],
        owner: &str,
        now: i64,
    ) -> Result<BTreeSet<String>> {
        self.renew_batch(home, candidates, owner, now, true)
    }

    fn renew_batch(
        &mut self,
        home: &Path,
        candidates: &[(&str, &str)],
        owner: &str,
        now: i64,
        allow_pending: bool,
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
                "NOT EXISTS (SELECT 1 FROM matters WHERE scope=?1 AND (status NOT IN ('delivered','cancelled') OR coalesce(cancel_json->>'settling',0)!=0)) ",include_str!("idle.sql")
            ))?;
            let mut pending = tx.prepare_cached(concat!(
                "SELECT 1 FROM logical_conversations c WHERE c.workspace_id=?1 AND c.bot_id=?2
                 AND NOT EXISTS(SELECT 1 FROM matters WHERE scope=?1 AND
                   (status!='pending' OR waiting_json IS NOT NULL OR delivery_json IS NOT NULL
                   OR active_run_id IS NOT NULL OR (cancel_json IS NOT NULL AND
                     (json_type(cancel_json,'$.reason') IS NOT 'null' OR
                      json_type(cancel_json,'$.settling') IS NOT 'false'))))
                 AND NOT EXISTS(SELECT 1 FROM matter_runs WHERE scope=?1) ",
                include_str!("idle.sql")
            ))?;
            let mut renew = tx.prepare_cached(
                "UPDATE workspace_writer SET lease_until=?1
                 WHERE workspace_id=?2 AND owner=?3 AND mode='active' AND lease_until>?4",
            )?;
            for &(workspace, bot) in candidates {
                let key = (workspace.to_owned(), bot.to_owned());
                let only_briefs = allow_pending && self.pending_only.contains(&key);
                let quiet = self.idle.contains(&key)
                    || (!only_briefs && idle.exists(params![workspace, bot])?);
                if !quiet
                    && !only_briefs
                    && !(allow_pending && pending.exists(params![workspace, bot])?)
                {
                    continue;
                }
                if renew.execute(params![until, workspace, owner, now])? == 1 {
                    if quiet {
                        self.idle.insert(key);
                    } else {
                        self.pending_only.insert(key);
                    }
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
        Ok(self.maintenance_need_detail(workspace)?.any())
    }

    pub fn maintenance_need_detail(&self, workspace: &str) -> Result<MaintenanceNeedDetail> {
        maintenance_need_detail_on_conn(&self.db, workspace, None)
    }
}

fn maintenance_need_detail_on_conn(
    db: &rusqlite::Connection,
    workspace: &str,
    idle_bot: Option<&str>,
) -> Result<MaintenanceNeedDetail> {
    let (has_business_work, has_resource_work): (bool, bool) = db
        .prepare_cached(concat!(
            "SELECT
                EXISTS (
                    SELECT 1 FROM logical_conversations c WHERE c.workspace_id=?1 AND (
                        CASE WHEN c.bot_id=?2 THEN 0 ELSE NOT (",
            "NOT EXISTS (SELECT 1 FROM matters WHERE scope=?1 AND (status NOT IN ('delivered','cancelled') OR coalesce(cancel_json->>'settling',0)!=0)) ",include_str!("idle.sql"),
            ") END)
                ),
                EXISTS (
                    SELECT 1 FROM logical_conversations c WHERE c.workspace_id=?1 AND EXISTS (
                        SELECT 1 FROM matter_runs r JOIN run_resources x USING(run_id)
                        WHERE r.scope=?1 AND (
                            x.worktree_cleanup_state IN ('live','claimed','blocked')
                            OR (x.worktree_cleanup_state='unknown'
                                AND (r.isolation='worktree' OR (r.isolation='none' AND r.state='settled')))
                        )
                    )
                )",
        ))?
        .query_row(params![workspace, idle_bot], |r| {
            Ok((r.get::<_, i64>(0)? != 0, r.get::<_, i64>(1)? != 0))
        })?;
    let resource_signature = if !has_business_work && has_resource_work {
        db.prepare_cached(
            "SELECT
                coalesce((SELECT projection_seq FROM workspace_writer WHERE workspace_id=?1), 0),
                coalesce(SUM(x.resource_revision), 0),
                coalesce(SUM(CASE x.worktree_cleanup_state
                    WHEN 'live' THEN 1
                    WHEN 'claimed' THEN 1000003
                    WHEN 'blocked' THEN 1000000007
                    WHEN 'unknown' THEN 1000000000039
                    ELSE 0 END), 0)
             FROM matter_runs r JOIN run_resources x USING(run_id)
             WHERE r.scope=?1 AND (
                x.worktree_cleanup_state IN ('live','claimed','blocked')
                OR (x.worktree_cleanup_state='unknown'
                    AND (r.isolation='worktree' OR (r.isolation='none' AND r.state='settled')))
             )",
        )?
        .query_row(params![workspace], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?
    } else {
        (0, 0, 0)
    };
    Ok(MaintenanceNeedDetail {
        has_business_work,
        has_resource_work,
        resource_signature,
    })
}
