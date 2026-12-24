use super::*;
use rusqlite::hooks::{AuthAction::*, AuthContext, Authorization};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownWorktreeCandidate {
    pub run_id: String,
    pub matter_id: String,
    pub session_id: String,
    pub epoch: i64,
    pub isolation: String,
    pub run_state: String,
    pub matter_status: String,
    pub resource_revision: i64,
    pub receipt_ref: Option<String>,
    pub resource_json: String,
}

pub struct MaintenanceWriter(
    pub(super) Connection,
    #[allow(dead_code)] std::fs::File,
    #[allow(dead_code)] Option<super::ActivePathGuard>,
);
impl MaintenanceWriter {
    pub fn open_isolated(root: &Path) -> Result<Self> {
        Self::open(root, &root.join("candidate.sqlite"))
    }
    pub fn open_live(data_home: &Path) -> Result<Self> {
        let path = super::super::MatterStore::new(data_home)
            .admitted_path()
            .map_err(|_| Error::Invalid)?;
        super::require_live_header(&path)?;
        Self::open(path.parent().ok_or(Error::Invalid)?, &path)
    }
    fn open(root: &Path, path: &Path) -> Result<Self> {
        let guard = super::acquire_live_guard(root)?;
        let (db, active) = if path.file_name() == Some(std::ffi::OsStr::new("matters.sqlite")) {
            let (db, active) = super::open_live_with_header(path, upgrade::connect)?;
            (db, Some(active))
        } else {
            (upgrade::connect(path)?, None)
        };
        if path.file_name() == Some(std::ffi::OsStr::new("matters.sqlite")) {
            upgrade::validate_live(&db, path)?;
        } else {
            upgrade::validate_full(&db)?;
        }
        db.authorizer(Some(|ctx: AuthContext<'_>| {
            if matches!(
                ctx.action,
                Read {
                    table_name: "external_protocol_approvals"
                        | "secondary_read_approvals"
                        | "worker_question_gates"
                        | "foreground_approvals"
                        | "foreground_execution_state"
                        | "foreground_artifacts"
                        | "foreground_slices"
                        | "foreground_user_stops"
                        | "foreground_children"
                        | "child_replies"
                        | "execution_turns"
                        | "foreground_execution_records"
                        | "background_admissions"
                        | "turn_attempts"
                        | "input_admissions"
                        | "foreground_answers"
                        | "foreground_boundaries",
                    ..
                }
            ) {
                return Authorization::Deny;
            }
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
        Ok(Self(db, guard, active))
    }
    pub fn list_unknown_worktree_candidates(
        &self,
        workspace: &str,
        after_run_id: &str,
        limit: usize,
    ) -> Result<Vec<UnknownWorktreeCandidate>> {
        let limit = limit.clamp(1, 2000) as i64;
        let mut stmt = self.0.prepare(
            "SELECT r.run_id, r.matter_id, r.session_id, r.epoch, r.isolation, r.state, m.status,
                    x.resource_revision, x.receipt_ref, x.resource_json
             FROM run_resources x
             JOIN matter_runs r ON r.run_id = x.run_id
             JOIN matters m ON m.matter_id = r.matter_id AND m.scope = r.scope
             WHERE r.scope = ?1
               AND r.run_id > ?2
               AND x.worktree_cleanup_state = 'unknown'
               AND r.state = 'settled'
               AND NOT EXISTS (
                 SELECT 1 FROM matter_run_leases l
                 WHERE l.run_id = r.run_id AND l.state = 'active'
               )
               AND NOT EXISTS (
                 SELECT 1 FROM worker_fences f
                 WHERE f.scope = r.scope AND f.session_id = r.session_id
                   AND (f.fenced = 1 OR f.disposition IN ('active', 'stopping'))
               )
               AND NOT EXISTS (
                 SELECT 1 FROM control_operations c
                 WHERE c.scope = r.scope AND c.state = 'unknown'
                   AND c.subject_id IN (r.run_id, r.matter_id, r.session_id)
               )
               AND NOT EXISTS (
                 SELECT 1 FROM worker_mailbox b
                 WHERE b.matter_id = r.matter_id AND b.run_id = r.run_id
                   AND b.state IN ('leased', 'unknown')
               )
               AND NOT EXISTS (
                 SELECT 1 FROM worker_checkpoints cp
                 WHERE cp.run_id = r.run_id
                   AND NOT EXISTS (SELECT 1 FROM worker_plan_heads h WHERE h.run_id = cp.run_id)
               )
             ORDER BY r.run_id
             LIMIT ?3",
        )?;
        let rows = stmt
            .query_map(params![workspace, after_run_id, limit], |r| {
                Ok(UnknownWorktreeCandidate {
                    run_id: r.get(0)?,
                    matter_id: r.get(1)?,
                    session_id: r.get(2)?,
                    epoch: r.get(3)?,
                    isolation: r.get(4)?,
                    run_state: r.get(5)?,
                    matter_status: r.get(6)?,
                    resource_revision: r.get(7)?,
                    receipt_ref: r.get(8)?,
                    resource_json: r.get(9)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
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
        resource_cas(&tx, run, revision, state, receipt, data)?;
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
        upgrade::validate_full(&eraser)?;
        f.check(&eraser)?;
        // Match the appender lock order. No file operation runs under a SQLite write lock.
        let mut locks = Vec::new();
        for logical in eraser.prepare("SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=? ORDER BY logical_conversation_id")?.query_map([f.workspace],|r|r.get::<_,String>(0))? {
            locks.push(v10_timeline::locked(&self.root,&logical?)?);
        }
        let children = |db: &Connection| -> Result<Vec<String>> {
            let mut q = db.prepare(
                "SELECT child_id FROM bus_quiet_sources WHERE workspace_id=? ORDER BY child_id",
            )?;
            Ok(q.query_map([f.workspace], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let sources = children(&eraser)?;
        // Removing the locator cannot certify erasure of the independent bus child.
        // Its owner must remove the private source before this workspace can be erased.
        for child in &sources {
            let path = self
                .root
                .parent()
                .ok_or(Error::Invalid)?
                .join("conversations")
                .join(format!("{child}.jsonl"));
            if !crate::valid_id(child, true)
                || !matches!(std::fs::symlink_metadata(path), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            {
                return Err(Error::Unknown);
            }
        }
        let tx = eraser.transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let w = f.workspace;
        if tx
            .prepare(
                "SELECT 1 FROM logical_conversations WHERE workspace_id=? AND quiet_incomplete=1",
            )?
            .exists([w])?
        {
            return Err(Error::Unknown);
        }
        if children(&tx)? != sources {
            return Err(Error::Unknown);
        }
        if !allow_unknown && tx.prepare("SELECT 1 WHERE  EXISTS(SELECT 1 FROM legacy_map WHERE workspace_id=?1 AND disposition='unknown')
          OR EXISTS(SELECT 1 FROM conversation_segments JOIN logical_conversations USING(logical_conversation_id)
          WHERE workspace_id=?1 AND state='quarantined')
          OR EXISTS(SELECT 1 FROM timeline_outbox JOIN logical_conversations ON logical_conversation_id=target_logical_conversation_id
          WHERE workspace_id=?1 AND state='dead_letter')
          OR EXISTS(SELECT 1 FROM data_migration_markers WHERE workspace_id=?1 AND state='quarantined')  OR
          EXISTS(SELECT 1 FROM review_leases a JOIN matter_results r USING(result_id) WHERE r.workspace_id=?1 AND a.state!='completed') OR
          EXISTS(SELECT 1 FROM historical_session_claims h WHERE h.scope=?1 AND (
            NOT EXISTS(SELECT 1 FROM matter_session_owners o WHERE o.scope=h.scope AND o.session_id=h.session_id AND o.matter_id=h.matter_id) OR
            EXISTS(SELECT 1 FROM matter_runs r WHERE r.scope=h.scope AND r.session_id=h.session_id) OR
            EXISTS(SELECT 1 FROM dispatch_preparations p WHERE p.scope=h.scope AND p.session_id=h.session_id))) OR
          EXISTS(SELECT 1 FROM worker_checkpoints c JOIN matter_runs r USING(run_id) WHERE r.scope=?1
            AND NOT EXISTS(SELECT 1 FROM worker_plan_heads h JOIN matter_runs n USING(run_id)
              WHERE h.plan_id=c.plan_id AND n.scope=r.scope AND n.matter_id=r.matter_id AND n.session_id=r.session_id
              AND (n.run_id=r.run_id OR (n.epoch>r.epoch AND r.state='settled')))) OR
          EXISTS(SELECT 1 FROM worker_question_gates q JOIN decision_gates g USING(gate_id) WHERE q.scope=?1 AND (g.status='open' OR (g.status='answered' AND NOT EXISTS(SELECT 1 FROM worker_mailbox a WHERE a.run_id=q.run_id AND a.epoch=q.epoch AND a.reply_to_seq=q.question_seq AND a.kind='answer')))) OR
          EXISTS(SELECT 1 FROM gate_continuation c JOIN matters m USING(matter_id)
             WHERE m.scope=?1 AND c.state IN ('leased','unknown','pending')) OR
          EXISTS(SELECT 1 FROM dispatch_preparations WHERE scope=?1 AND state IN ('unknown','blocked')) OR
          EXISTS(SELECT 1 FROM control_operations WHERE scope=?1 AND state='unknown')  OR EXISTS(SELECT 1
          FROM turn_attempts JOIN logical_conversations USING(logical_conversation_id) WHERE workspace_id=?1
          AND state IN ('effect_unknown','preparing','running','parked','suspended','waiting_children')) OR EXISTS(
          SELECT 1 FROM external_protocol_approvals WHERE workspace_id=?1 AND phase!='closed') OR EXISTS(
          SELECT 1 FROM secondary_read_approvals WHERE workspace_id=?1 AND phase!='closed') OR EXISTS(
          SELECT 1 FROM foreground_approvals p JOIN turn_attempts a USING(attempt_id) JOIN logical_conversations l USING(logical_conversation_id)
          WHERE l.workspace_id=?1 AND p.phase!='closed') OR EXISTS(
          SELECT 1 FROM foreground_execution_state r JOIN logical_conversations l USING(logical_conversation_id)
          LEFT JOIN turn_attempts a ON a.attempt_id=r.attempt_id AND a.logical_conversation_id=r.logical_conversation_id AND (a.model_turn_id=r.turn_id OR EXISTS(SELECT 1 FROM foreground_slices s WHERE s.attempt_id=a.attempt_id AND s.turn_id=r.turn_id))
          LEFT JOIN input_admissions i ON i.logical_conversation_id=r.logical_conversation_id AND i.input_id=a.input_id
          LEFT JOIN background_admissions b ON b.attempt_id=a.attempt_id AND b.logical_conversation_id=l.logical_conversation_id
          WHERE l.workspace_id=?1 AND (r.phase!='closed' OR coalesce(i.generation,b.generation) IS NOT r.generation OR a.state NOT IN ('answered','failed','cancelled','deferred'))) OR EXISTS(
          SELECT 1 FROM foreground_execution_records r JOIN logical_conversations l USING(logical_conversation_id)
          LEFT JOIN turn_attempts a ON a.attempt_id=r.attempt_id AND a.logical_conversation_id=r.logical_conversation_id AND (a.model_turn_id=r.turn_id OR EXISTS(SELECT 1 FROM foreground_slices s WHERE s.attempt_id=a.attempt_id AND s.turn_id=r.turn_id))
          LEFT JOIN input_admissions i ON i.logical_conversation_id=r.logical_conversation_id AND i.input_id=a.input_id
          LEFT JOIN background_admissions b ON b.attempt_id=a.attempt_id AND b.logical_conversation_id=l.logical_conversation_id
          WHERE l.workspace_id=?1 AND (coalesce(i.generation,b.generation) IS NOT r.generation OR a.state NOT IN ('answered','failed','cancelled','deferred'))) OR EXISTS(
          SELECT 1 FROM foreground_answers q JOIN logical_conversations l USING(logical_conversation_id)
          LEFT JOIN input_admissions i USING(logical_conversation_id,input_id)
          LEFT JOIN timeline_outbox o ON o.deterministic_message_id=i.input_ref AND o.target_logical_conversation_id=l.logical_conversation_id
          WHERE l.workspace_id=?1 AND (o.payload_json->>'questionId' IS NOT q.question_id OR o.payload_json->>'input' IS NOT q.input_id)) OR EXISTS(
          SELECT 1 FROM turn_attempts a JOIN logical_conversations l USING(logical_conversation_id)
          LEFT JOIN input_admissions i USING(logical_conversation_id,input_id) WHERE l.workspace_id=?1
          AND ((a.attempt_kind='foreground' AND (i.original_attempt_id IS NULL OR a.input_ref!=i.input_ref))
          OR (a.attempt_kind='background' AND NOT EXISTS(SELECT 1 FROM background_admissions b WHERE b.attempt_id=a.attempt_id AND b.logical_conversation_id=l.logical_conversation_id))))  OR EXISTS(SELECT 1 FROM matter_runs r LEFT JOIN run_resources
          USING(run_id) WHERE scope=?1 AND (state='effect_unknown' OR worktree_cleanup_state='unknown'))  OR
          EXISTS(SELECT 1 FROM matter_results WHERE workspace_id=?1 AND 'unknown' IN
          (execution_outcome,verification_status,finalization_status,timeline_delivery_status))  OR
          EXISTS(SELECT 1 FROM worker_mailbox JOIN matters USING(matter_id) WHERE scope=?1 AND
          state='unknown')")?.exists([w])? {
            return Err(Error::Unknown);
        }
        let root = Path::new(tx.path().ok_or(Error::Invalid)?)
            .parent()
            .ok_or(Error::Invalid)?;
        for row in tx
            .prepare(
                "SELECT artifact_id,commit_state FROM foreground_artifacts WHERE workspace_id=?",
            )?
            .query_map([w], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
        {
            let (id, state) = row?;
            if state.starts_with("pending") || uuid::Uuid::parse_str(&id).is_err() {
                return Err(Error::Unknown);
            }
            let dir = root.join(format!("private-result-{id}"));
            match dir.symlink_metadata() {
                Ok(m) if m.is_dir() => std::fs::remove_dir_all(dir)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                _ => return Err(Error::Unknown),
            }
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

pub(super) fn resource_cas(
    db: &Connection,
    run: &str,
    revision: i64,
    state: &str,
    receipt: &str,
    data: &Value,
) -> Result<()> {
    one(if revision == 0 {
        db.execute(
            "INSERT INTO run_resources VALUES(?,1,?,?,?)",
            params![run, state, receipt, data.to_string()],
        )?
    } else {
        db.execute(
                "UPDATE run_resources SET
                  resource_revision=resource_revision+1,worktree_cleanup_state=?,receipt_ref=?,resource_json=? WHERE
                  run_id=? AND resource_revision=? AND NOT EXISTS(
                    SELECT 1 FROM worker_checkpoints c WHERE c.run_id=run_resources.run_id
                    AND NOT EXISTS(SELECT 1 FROM worker_plan_heads h WHERE h.run_id=c.run_id))",
                params![state, receipt, data.to_string(), run, revision],
            )?
    })?;
    Ok(())
}

pub struct WorktreeCard<'a> {
    pub bot: &'a str,
    pub run: Run<'a>,
    pub request_digest: &'a str,
    pub resource_revision: i64,
    pub resource_state: &'a str,
    pub resource_data: &'a Value,
    pub receipt: Option<&'a Value>,
}
impl MatterKernelV10 {
    /// Pending reserves the effect. The verified receipt and resource CAS share
    /// one transaction, so a failed CAS never publishes a successful Git action.
    pub fn save_worktree_card(&mut self, op: Operation, card: WorktreeCard) -> Result<()> {
        let f = op.fence;
        if op.key.is_empty()
            || card.request_digest.is_empty()
            || card.bot.is_empty()
            || card.receipt.is_some_and(|v| v["operationId"] != op.key)
        {
            return Err(Error::Invalid);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let run = card.run;
        let fingerprint = hash(
            json!([
                f.workspace,
                card.bot,
                "worktree_card",
                run.matter,
                run.run,
                run.epoch,
                card.request_digest
            ])
            .to_string()
            .as_bytes(),
        );
        let prior=tx.query_row("SELECT state,receipt_json,method='worktree_card' AND subject_id=? AND fingerprint=? FROM control_operations
            WHERE scope=? AND principal=? AND operation_id=?",params![run.run,fingerprint,f.workspace,card.bot,op.key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,bool>(2)?))).optional()?;
        if let Some((state, previous, matches)) = prior {
            if !matches || state == "unknown" {
                return Err(Error::OperationConflict);
            }
            if state == "committed" {
                return if previous == card.receipt.map(Value::to_string) {
                    Ok(())
                } else {
                    Err(Error::OperationConflict)
                };
            }
        }
        run.check(&tx, f.workspace)?;
        if !tx
            .prepare("SELECT 1 FROM matters WHERE scope=? AND matter_id=? AND owner_bot_id=?")?
            .exists(params![f.workspace, run.matter, card.bot])?
        {
            return Err(Error::Fenced);
        }
        let receipt = card.receipt.map(Value::to_string);
        one(tx.execute("INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
            VALUES(?,?,?,'worktree_card',?,?,?,?,?) ON CONFLICT(scope,principal,operation_id) DO UPDATE SET
            state=excluded.state,receipt_json=excluded.receipt_json,updated_at_ms=excluded.updated_at_ms WHERE control_operations.state='pending'",
            params![f.workspace,card.bot,op.key,fingerprint,if receipt.is_some(){"committed"}else{"pending"},run.run,receipt,f.now])?)?;
        resource_cas(
            &tx,
            run.run,
            card.resource_revision,
            card.resource_state,
            op.key,
            card.resource_data,
        )?;
        if card.receipt.is_some() {
            f.advance(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }
}
