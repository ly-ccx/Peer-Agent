use super::*;
use rusqlite::hooks::{AuthAction::*, AuthContext, Authorization};

pub struct MaintenanceWriter(pub(super) Connection, #[allow(dead_code)] std::fs::File);
impl MaintenanceWriter {
    pub fn open_isolated(root: &Path) -> Result<Self> {
        Self::open(root, &root.join("candidate.sqlite"))
    }
    pub fn open_live(data_home: &Path) -> Result<Self> {
        let path = super::super::MatterStore::new(data_home)
            .admitted_path()
            .map_err(|_| Error::Invalid)?;
        Self::open(path.parent().ok_or(Error::Invalid)?, &path)
    }
    fn open(root: &Path, path: &Path) -> Result<Self> {
        let guard = cutover::writer_guard(root)?;
        let db = upgrade::connect(path)?;
        upgrade::validate(&db)?;
        db.authorizer(Some(|ctx: AuthContext<'_>| {
            if ctx.accessor.is_none()
                && matches!(
                    ctx.action,
                    Select
                        | Read { .. }
                        | Transaction { .. }
                        | Insert {
                            table_name: "run_resources" | "matter_view_meta"
                        }
                        | Update {
                            table_name: "run_resources",
                            column_name: "resource_revision"
                                | "worktree_cleanup_state"
                                | "receipt_ref"
                                | "resource_json"
                        }
                        | Update {
                            table_name: "matter_view_meta",
                            column_name: "title" | "read_cursor" | "revision"
                        }
                )
            {
                Authorization::Allow
            } else {
                Authorization::Deny
            }
        }));
        Ok(Self(db, guard))
    }
    pub fn update_run_resource(
        &mut self,
        run: &str,
        revision: i64,
        state: &str,
        receipt: &str,
        data: &Value,
    ) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        one(if revision == 0 {
            tx.execute(
                "INSERT INTO run_resources VALUES(?,1,?,?,?)",
                params![run, state, receipt, data.to_string()],
            )?
        } else {
            tx.execute(
                "UPDATE run_resources SET
                  resource_revision=resource_revision+1,worktree_cleanup_state=?,receipt_ref=?,resource_json=? WHERE
                  run_id=? AND resource_revision=?",
                params![state, receipt, data.to_string(), run, revision],
            )?
        })?;
        tx.commit()?;
        Ok(())
    }
    pub fn update_matter_view_meta(
        &mut self,
        m: &str,
        revision: i64,
        title: &str,
        cursor: i64,
    ) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        one(if revision == 0 {
            tx.execute(
                "INSERT INTO matter_view_meta VALUES(?,?,?,1)",
                params![m, title, cursor],
            )?
        } else {
            tx.execute("UPDATE matter_view_meta SET revision=revision+1,title=?,read_cursor=? WHERE matter_id=? AND
              revision=? AND read_cursor<=?", params![title, cursor, m, revision, cursor])?
        })?;
        tx.commit()?;
        Ok(())
    }
}
impl MatterKernelV10 {
    pub fn erase_workspace(&mut self, f: Fence, allow_unknown: bool) -> Result<()> {
        let mut eraser = upgrade::connect(Path::new(self.db.path().ok_or(Error::Invalid)?))?;
        upgrade::validate(&eraser)?;
        f.check(&eraser)?;
        // Match the appender lock order. No file operation runs under a SQLite write lock.
        let mut locks = Vec::new();
        for logical in eraser.prepare("SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=? ORDER BY logical_conversation_id")?.query_map([f.workspace],|r|r.get::<_,String>(0))? {
            locks.push(v10_timeline::locked(&self.root,&logical?)?);
        }
        let tx = eraser.transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let w = f.workspace;
        if !allow_unknown && tx.prepare("SELECT 1 WHERE  EXISTS(SELECT 1 FROM legacy_map WHERE workspace_id=?1 AND disposition='unknown')
          OR EXISTS(SELECT 1 FROM conversation_segments JOIN logical_conversations USING(logical_conversation_id)
          WHERE workspace_id=?1 AND state='quarantined')
          OR EXISTS(SELECT 1 FROM timeline_outbox JOIN logical_conversations ON logical_conversation_id=target_logical_conversation_id
          WHERE workspace_id=?1 AND state='dead_letter')
          OR EXISTS(SELECT 1 FROM data_migration_markers WHERE workspace_id=?1 AND state='quarantined')  OR
          EXISTS(SELECT 1 FROM control_operations WHERE scope=?1 AND state='unknown')  OR EXISTS(SELECT 1
          FROM turn_attempts JOIN logical_conversations USING(logical_conversation_id) WHERE workspace_id=?1
          AND state='effect_unknown')  OR EXISTS(SELECT 1 FROM matter_runs r LEFT JOIN run_resources
          USING(run_id) WHERE scope=?1 AND (state='effect_unknown' OR worktree_cleanup_state='unknown'))  OR
          EXISTS(SELECT 1 FROM matter_results WHERE workspace_id=?1 AND 'unknown' IN
          (execution_outcome,verification_status,finalization_status,timeline_delivery_status))  OR
          EXISTS(SELECT 1 FROM worker_mailbox JOIN matters USING(matter_id) WHERE scope=?1 AND
          state='unknown')")?.exists([w])? {
            return Err(Error::Unknown);
        }
        tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
        for statement in include_str!("erase.sql")
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            tx.execute(statement, [w])?;
        }
        tx.commit()?;
        for (_lock, dir) in locks {
            std::fs::remove_dir_all(dir)?;
        }
        Ok(())
    }
}
