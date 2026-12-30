//! Recover the current authorized slot only. Never replay a tool or alter an
//! existing result, a retired slot, a checkout or its independent stop fence.
use super::*;

pub(super) fn interrupt_reader(
    db: &Connection,
    op: Operation,
    r: Run,
    reason: &str,
) -> Result<Option<String>> {
    let state: Option<String> = db
        .query_row(
            "SELECT state FROM authorized_run_slots
         WHERE scope=? AND matter_id=? AND run_id=? AND epoch=? AND version=?
           AND execution_mode='read_only'
           AND state IN ('reserved','running','waiting','stopping')",
            params![op.fence.workspace, r.matter, r.run, r.epoch, r.version],
            |row| row.get(0),
        )
        .optional()?;
    let Some(state) = state else { return Ok(None) };
    db.execute("UPDATE matter_run_leases SET state='expired',updated_at=? WHERE matter_id=? AND run_id=? AND follow_up_epoch=? AND state='active'",params![op.fence.now,r.matter,r.run,r.epoch])?;
    let digest = hash(&serde_json::to_vec(&(r, reason, op.key))?);
    let result = r.finish_released(db, op, &digest, "interrupted", "skipped", &state)?;
    results::record_review(
        db,
        &result,
        1,
        "skipped",
        &json!({"failureReasonCode":reason}),
    )?;
    Ok(Some(result))
}

mod released_write;
pub use released_write::ReleasedWriteProof;

pub struct UnconfirmedWorker {
    pub matter: String,
    pub revision: i64,
    pub run: String,
    pub session: String,
    pub epoch: i64,
    pub plan: String,
    pub resume: String,
    pub read_only: bool,
    pub isolation: String,
    pub binding: Option<String>,
    pub prior_report: Option<(i64, crate::WrittenArtifact)>,
    // The original token, run version and checkpoint version must still match
    // when the writer commits recovery, even after a workspace handoff.
    release: Option<(i64, i64, i64)>,
    write_window: Option<(i64, i64)>,
}

impl UnconfirmedWorker {
    pub fn released_reader(&self) -> bool {
        self.read_only && self.release.is_some()
    }
    pub fn can_register_write_at(&self, end: i64) -> bool {
        self.write_window
            .is_some_and(|(start, release)| (start..=release).contains(&end))
    }
    pub fn released_write_token(&self) -> Option<i64> {
        self.release
            .filter(|_| !self.read_only)
            .map(|(token, ..)| token)
    }
}

/// Read-only authoritative fact about a Matter / Run referenced by an ObligationGrant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObligationRunFact {
    pub matter_status: String,
    pub is_active_run: bool,
    pub run_state: Option<String>,
    pub read_only: bool,
    pub started: bool,
    pub settled_result: bool,
}

/// Sanitized audit summary for a single orphaned `control_operations` row
/// deterministically reconciled under fail-closed zero-live-execution checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciledControlOp {
    pub principal: String,
    pub operation_id: String,
    pub method: String,
    pub subject_id: String,
    pub reason: &'static str,
}

/// The persisted assignment identifies both the linked checkout and its
/// repository. Consumers must still check the live Git registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedWorktreeBinding {
    pub worktree: PathBuf,
    pub repo_root: PathBuf,
    pub repo_common_dir: PathBuf,
}

impl MatterKernelV10 {
    /// A workspace can outlive one Bot registration. Link previews can list
    /// workspace paths, but a task read grant needs an exact owner and binding.
    pub fn owned_worktree_bindings(
        &self,
        scope: &str,
        owner: &str,
    ) -> Result<Vec<ManagedWorktreeBinding>> {
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT
                    x.resource_json->>'$.deliveryBinding.worktreePath',
                    x.resource_json->>'$.deliveryBinding.repoRoot',
                    x.resource_json->>'$.deliveryBinding.repoCommonDir'
             FROM matters m
             JOIN matter_runs r USING(scope, matter_id)
             JOIN run_resources x USING(run_id)
             WHERE m.scope=?1 AND m.owner_bot_id=?2 AND r.isolation='worktree'
               AND x.worktree_cleanup_state IN ('live','blocked','unknown')",
        )?;
        let mut rows = stmt.query(params![scope, owner])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let path = |index: usize| {
                let p = PathBuf::from(row.get_ref(index).ok()?.as_str().ok()?);
                p.is_absolute().then_some(p)
            };
            if let (Some(worktree), Some(repo_root), Some(repo_common_dir)) =
                (path(0), path(1), path(2))
            {
                out.push(ManagedWorktreeBinding {
                    worktree,
                    repo_root,
                    repo_common_dir,
                });
            }
        }
        Ok(out)
    }

    /// Read-only list of retained managed worktree paths recorded for `scope`
    /// in v10 `run_resources` (excluding already-cleaned worktrees). Used by
    /// read-only Markdown link resolution without scanning legacy `goal-plans/`.
    pub fn workspace_managed_worktrees(&self, scope: &str) -> Result<Vec<PathBuf>> {
        let mut stmt = self.db.prepare(
            "SELECT COALESCE(
                        NULLIF(trim(x.resource_json->>'$.deliveryBinding.worktreePath'), ''),
                        NULLIF(trim(x.resource_json->>'$.git.worktreePath'), '')
                    ) AS wt
             FROM matter_runs r
             JOIN run_resources x USING(run_id)
             WHERE r.scope = ?1
               AND r.isolation = 'worktree'
               AND x.worktree_cleanup_state != 'cleaned'
             ORDER BY r.rowid DESC",
        )?;
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for row in stmt.query_map(params![scope], |r| r.get::<_, Option<String>>(0))? {
            if let Some(raw) = row?
                && !raw.is_empty()
                && seen.insert(raw.clone())
            {
                let p = PathBuf::from(raw);
                if p.is_absolute() {
                    out.push(p);
                }
            }
        }
        Ok(out)
    }

    pub fn lookup_obligation_run_fact(
        &self,
        workspace: &str,
        session_id: &str,
        matter_id: Option<&str>,
    ) -> Result<Option<ObligationRunFact>> {
        if !session_id.is_empty()
            && let Some(row) = self
                .db
                .query_row(
                    "SELECT m.status,
                            m.active_run_id = r.run_id,
                            r.state,
                            r.execution_mode = 'read_only',
                            r.started_at IS NOT NULL,
                            EXISTS(
                                SELECT 1 FROM matter_results res
                                WHERE res.run_id = r.run_id
                                  AND res.execution_outcome IN ('completed','cancelled','failed','interrupted')
                            )
                     FROM matter_runs r
                     JOIN matters m USING(scope, matter_id)
                     WHERE r.scope = ?1 AND r.session_id = ?2
                     ORDER BY r.epoch DESC, r.attempt_no DESC
                     LIMIT 1",
                    params![workspace, session_id],
                    |row| {
                        Ok(ObligationRunFact {
                            matter_status: row.get(0)?,
                            is_active_run: row.get::<_, Option<bool>>(1)?.unwrap_or(false),
                            run_state: Some(row.get(2)?),
                            read_only: row.get(3)?,
                            started: row.get(4)?,
                            settled_result: row.get(5)?,
                        })
                    },
                )
                .optional()?
        {
            return Ok(Some(row));
        }
        if let Some(mid) = matter_id.filter(|s| !s.is_empty()) {
            let row = self
                .db
                .query_row(
                    "SELECT m.status,
                            m.active_run_id IS NOT NULL AND m.active_run_id = r.run_id,
                            r.state,
                            COALESCE(r.execution_mode = 'read_only', 0),
                            r.started_at IS NOT NULL,
                            CASE
                                WHEN r.run_id IS NULL THEN 0
                                ELSE EXISTS(
                                    SELECT 1 FROM matter_results res
                                    WHERE res.run_id = r.run_id
                                      AND res.execution_outcome IN ('completed','cancelled','failed','interrupted')
                                )
                            END
                     FROM matters m
                     LEFT JOIN matter_runs r
                       ON r.scope = m.scope AND r.matter_id = m.matter_id AND r.run_id = m.active_run_id
                     WHERE m.scope = ?1 AND m.matter_id = ?2
                     LIMIT 1",
                    params![workspace, mid],
                    |row| {
                        Ok(ObligationRunFact {
                            matter_status: row.get(0)?,
                            is_active_run: row.get::<_, Option<bool>>(1)?.unwrap_or(false),
                            run_state: row.get(2)?,
                            read_only: row.get(3)?,
                            started: row.get(4)?,
                            settled_result: row.get(5)?,
                        })
                    },
                )
                .optional()?;
            return Ok(row);
        }
        Ok(None)
    }

    pub fn unconfirmed_workers(
        &self,
        workspace: &str,
        bot: &str,
        logical: &str,
    ) -> Result<Vec<UnconfirmedWorker>> {
        let mut query = self.db.prepare(
            "SELECT m.matter_id,m.revision,r.run_id,r.session_id,r.epoch,
            c.plan_id,c.resume_json,r.execution_mode='read_only',r.isolation,x.resource_json,
            r.state,lease.fencing_token,r.version,c.version,
            CASE WHEN r.execution_mode='write' AND r.delivery_contract='code_patch' AND r.isolation='worktree'
            AND r.state='running' AND x.worktree_cleanup_state='live' THEN r.started_at END,
            CAST(lease.updated_at AS INTEGER),a.version,a.relative_path,a.bytes,a.sha256
          FROM matters m JOIN authorized_run_slots r USING(scope,matter_id)
          JOIN worker_plan_heads h USING(run_id) JOIN worker_checkpoints c USING(run_id,plan_id)
          LEFT JOIN run_resources x USING(run_id)
          LEFT JOIN matter_artifacts a ON a.matter_id=m.matter_id AND a.run_id=r.session_id AND a.kind='report'
            AND a.version=(SELECT MAX(v.version) FROM matter_artifacts v
                           WHERE v.matter_id=m.matter_id AND v.run_id=r.session_id AND v.kind='report')
          LEFT JOIN matter_run_leases lease ON lease.run_id=r.run_id AND lease.matter_id=m.matter_id AND lease.follow_up_epoch=r.epoch
          WHERE m.scope=? AND m.owner_bot_id=? AND m.logical_conversation_id=? AND m.status='in_progress'
          AND m.active_run_id=r.run_id AND (r.state='effect_unknown' OR
              (r.state='running' AND r.started_at IS NOT NULL
               AND r.ended_at IS NULL AND m.waiting_json IS NULL AND coalesce(m.cancel_json->>'settling',0)=0
               AND r.brief_revision=m.brief_revision AND lease.state='released'))
          AND (r.started_at IS NOT NULL OR r.execution_mode='read_only') AND NOT EXISTS(SELECT 1 FROM matter_results WHERE run_id=r.run_id)
          AND NOT EXISTS(SELECT 1 FROM matter_run_leases WHERE run_id=r.run_id AND state='active' AND heartbeat_at_ms+ttl_ms>?)",
        )?;
        let now = chrono::Utc::now().timestamp_millis();
        let rows = query.query_map(params![workspace, bot, logical, now], |row| {
            Ok(UnconfirmedWorker {
                matter: row.get(0)?,
                revision: row.get(1)?,
                run: row.get(2)?,
                session: row.get(3)?,
                epoch: row.get(4)?,
                plan: row.get(5)?,
                resume: row.get(6)?,
                read_only: row.get(7)?,
                isolation: row.get(8)?,
                binding: row.get(9)?,
                prior_report: match row.get::<_, Option<i64>>(16)? {
                    Some(v) => Some((
                        v,
                        crate::WrittenArtifact {
                            relative_path: row.get(17)?,
                            bytes: row.get(18)?,
                            sha256: row.get(19)?,
                        },
                    )),
                    None => None,
                },
                write_window: row.get::<_, Option<i64>>(14)?.zip(row.get(15)?),
                release: if row.get::<_, String>(10)? == "running" {
                    Some((row.get(11)?, row.get(12)?, row.get(13)?))
                } else {
                    None
                },
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn register_report(
    db: &Connection,
    f: Fence,
    r: Run,
    session: &str,
    a: &crate::WrittenArtifact,
) -> Result<Value> {
    let Run {
        matter, run, epoch, ..
    } = r;
    let previous: i64 = db.query_row(
        "SELECT coalesce(MAX(version),0) FROM matter_artifacts WHERE matter_id=? AND run_id=? AND kind='report'",
        params![matter,session], |row|row.get(0)
    )?;
    let version = previous.checked_add(1).ok_or(Error::Conflict)?;
    if previous > epoch
        || a.relative_path != format!("runs/{session}/report.v{version}.md")
        || a.bytes == 0
        || a.sha256.len() != 64
    {
        return Err(Error::Conflict);
    }
    db.execute("INSERT INTO matter_artifacts(matter_id,kind,run_id,version,relative_path,sha256,bytes,created_at) VALUES(?,'report',?,?,?,?,?,?)",
        params![matter,session,version,a.relative_path,a.sha256,a.bytes,crate::lease::stamp(f.now).map_err(|_|Error::Invalid)?])?;
    let refs = json!([format!("artifact:sha256:{}", a.sha256)]);
    one(db.execute(
        "UPDATE worker_checkpoints
         SET progress_json=json_set(progress_json,'$.evidenceRefs',json(?)),version=version+1,updated_at=?
         WHERE run_id=? AND plan_id=(SELECT plan_id FROM worker_plan_heads WHERE run_id=?)",
        params![refs.to_string(),f.now,run,run],
    )?)?;
    Ok(refs)
}

pub enum WorkerResolution<'a> {
    RecoveredReport(&'a crate::WrittenArtifact),
    ReleasedReader {
        candidate: &'a UnconfirmedWorker,
        report: Option<&'a crate::WrittenArtifact>,
    },
    ReleasedWriter {
        candidate: &'a UnconfirmedWorker,
        proof: Option<&'a ReleasedWriteProof>,
    },
    InterruptedReader,
    CleanCheckout,
    OwnerAcknowledged,
}

impl MatterActor {
    pub fn reconcile_worker(
        &self,
        op: Operation,
        bot: &str,
        logical: &str,
        matter: &str,
        revision: i64,
        resolution: WorkerResolution<'_>,
    ) -> Result<String> {
        let f = op.fence;
        let (released, write_proof) = match &resolution {
            WorkerResolution::ReleasedReader { candidate, .. } if candidate.released_reader() => {
                (Some(*candidate), None)
            }
            WorkerResolution::ReleasedWriter { candidate, proof }
                if candidate.released_write_token().is_some() =>
            {
                (Some(*candidate), *proof)
            }
            WorkerResolution::ReleasedReader { .. } | WorkerResolution::ReleasedWriter { .. } => {
                return Err(Error::Conflict);
            }
            _ => (None, None),
        };
        let (reason, report) = match resolution {
            WorkerResolution::ReleasedReader { report, .. } => (
                if report.is_some() {
                    "recovered_report"
                } else {
                    "worker_report_unconfirmed"
                },
                report,
            ),
            WorkerResolution::ReleasedWriter { proof, .. } => {
                ("released_writer", proof.map(|p| &p.report))
            }
            WorkerResolution::RecoveredReport(artifact) => ("recovered_report", Some(artifact)),
            WorkerResolution::InterruptedReader => ("interrupted_reader", None),
            WorkerResolution::CleanCheckout => ("clean_checkout", None),
            WorkerResolution::OwnerAcknowledged => ("owner_reconciled", None),
        };
        let old = (bot, logical, revision, reason, report.map(|a| &a.sha256));
        // Preserve the canonical replay key of pre-existing reconciliations.
        let fingerprint = match released.filter(|c| !c.read_only) {
            Some(c) => json!([
                old,
                c.run,
                c.epoch,
                c.release,
                write_proof.map(|p| (&p.candidate_digest, &p.head, p.ended_at))
            ]),
            None => json!(old),
        };
        let apply = |db: &Connection| -> Result<String> {
            super::super::erasure::check_pending(db).map_err(|_| Error::Fenced)?;
            let mut blocked = db.prepare(
                    "SELECT 1 FROM data_migration_markers WHERE workspace_id=? AND state IN ('copying','quarantined')
                     UNION ALL SELECT 1 FROM legacy_map WHERE workspace_id=? AND disposition='unknown'",
                )?;
            if blocked.exists(params![f.workspace, f.workspace])? {
                return Err(Error::Fenced);
            }
            let confirmed = matches!(resolution, WorkerResolution::OwnerAcknowledged);
            // A released lease cannot expire a second time. Only a worker with
            // the original authorized slot can leave running via this path.
            let state = if let Some(c) = released {
                let (token, run_version, checkpoint_version) = c.release.ok_or(Error::Conflict)?;
                if c.matter != matter || c.revision != revision || !db.prepare(
                    "SELECT 1 FROM authorized_run_slots r JOIN matters m USING(scope,matter_id)
                     JOIN worker_plan_heads h USING(run_id) JOIN worker_checkpoints ck USING(run_id,plan_id)
                     JOIN matter_run_leases b USING(matter_id,run_id)
                     WHERE r.scope=? AND r.matter_id=? AND r.run_id=? AND r.session_id=? AND r.epoch=?
                       AND r.version=? AND ck.plan_id=? AND ck.version=? AND ck.resume_json=?
                       AND b.follow_up_epoch=r.epoch AND b.fencing_token=? AND b.state='released'
                       AND r.state='running' AND r.started_at IS NOT NULL AND r.ended_at IS NULL
                       AND m.waiting_json IS NULL AND coalesce(m.cancel_json->>'settling',0)=0 AND (r.execution_mode='read_only')=?
                       AND m.active_run_id=r.run_id AND r.brief_revision=m.brief_revision"
                )?.exists(params![f.workspace,matter,c.run,c.session,c.epoch,run_version,c.plan,checkpoint_version,c.resume,token,c.read_only])? {
                    return Err(Error::Conflict);
                }
                "running"
            } else {
                "effect_unknown"
            };
            let (run, epoch, version, session, reader, isolation): (String, i64, i64, String, bool, String) = db.query_row(
                    "SELECT r.run_id,r.epoch,r.version,r.session_id,r.execution_mode='read_only',r.isolation
                    FROM authorized_run_slots r JOIN matters m USING(scope,matter_id)
                    JOIN logical_conversations l ON l.logical_conversation_id=m.logical_conversation_id AND l.workspace_id=m.scope AND l.bot_id=m.owner_bot_id
                    WHERE m.scope=?1 AND m.owner_bot_id=?2 AND m.logical_conversation_id=?3 AND m.matter_id=?4 AND m.revision=?5
                    AND m.status='in_progress' AND m.active_run_id=r.run_id AND r.state=?8 AND (r.started_at IS NOT NULL OR r.execution_mode='read_only')
                    AND NOT EXISTS(SELECT 1 FROM matter_results WHERE run_id=r.run_id)
                    AND NOT EXISTS(SELECT 1 FROM matter_run_leases WHERE run_id=r.run_id AND state='active' AND heartbeat_at_ms+ttl_ms>?6 AND ?7=0)
                    AND NOT EXISTS(SELECT 1 FROM worker_mailbox WHERE run_id=r.run_id AND (kind='settled' OR state IN ('leased','unknown')))
                    AND NOT EXISTS(SELECT 1 FROM control_operations WHERE scope=?1 AND subject_id IN (?4,r.run_id,r.session_id) AND state IN ('pending','unknown'))",
                    params![f.workspace,bot,logical,matter,revision,f.now,confirmed,state],
                    |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?)),
                ).optional()?.ok_or(Error::Conflict)?;
            if (matches!(
                resolution,
                WorkerResolution::RecoveredReport(_) | WorkerResolution::InterruptedReader
            ) && !reader)
                || (matches!(resolution, WorkerResolution::CleanCheckout)
                    && (reader || isolation != "worktree"))
            {
                return Err(Error::Conflict);
            }
            // Once an already released writer is marked unknown, a later
            // clean tree cannot disprove its effects or stand in for delivery.
            if matches!(resolution, WorkerResolution::CleanCheckout)
                && db.prepare("SELECT 1 FROM matter_run_leases WHERE run_id=?1 AND follow_up_epoch=?2 AND state='released'
                    UNION ALL SELECT 1 FROM matter_delivery_candidates WHERE scope=?3 AND run_id=?4 AND epoch=?2 AND kind='explicit'")?
                    .exists(params![run,epoch,f.workspace,session])? { return Err(Error::Conflict); }
            let r = Run {
                matter,
                run: &run,
                epoch,
                version,
            };
            if let Some(c) = released.filter(|c| !c.read_only) {
                return released_write::reconcile(db, op, r, c, write_proof);
            }
            let mut review = json!({"failureReasonCode":reason});
            let (outcome, digest) = if let Some(a) = report {
                let refs = register_report(db, f, r, &session, a)?;
                review = json!({"recovery":"matched_terminal_report"});
                (
                    "completed",
                    hash(&serde_json::to_vec(&(
                        &a.sha256,
                        Option::<String>::None,
                        refs,
                        "completed",
                    ))?),
                )
            } else {
                (
                    "interrupted",
                    hash(&serde_json::to_vec(&(r, reason, op.key))?),
                )
            };
            db.execute("UPDATE matter_run_leases SET state='expired',updated_at=? WHERE run_id=? AND state='active' AND (heartbeat_at_ms+ttl_ms<=? OR ?)",params![f.now,run,f.now,confirmed])?;
            let result = r.finish_released(db, op, &digest, outcome, "skipped", state)?;
            results::record_review(db, &result, 1, "skipped", &review)?;
            one(db.execute("UPDATE matters SET revision=revision+1,changed_at=? WHERE scope=? AND matter_id=? AND revision=?",params![f.now,f.workspace,matter,revision])?)?;
            Ok(result)
        };
        self.with_writer(Some(bot), |conn| {
            let value = MatterKernelV10::write_on(
                conn,
                op,
                "reconcile_worker",
                Some(matter),
                fingerprint,
                apply,
            );
            let dirty = value.is_ok();
            Ok((value, dirty))
        })
        .map_err(|_| Error::Unknown)?
    }
}

impl MatterKernelV10 {
    /// This generation is committed to the local, atomic handoff. It will
    /// never execute the fallback model call. Older and direct claims lack
    /// this proof even when there is no external CLI transport record.
    pub fn mark_local_wake_claim(
        &mut self,
        f: Fence,
        run: &str,
        epoch: i64,
        seq: i64,
        generation: i64,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let key = hash(json!([run, epoch, seq, generation]).to_string().as_bytes());
        one(tx.execute(
            "INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
             SELECT r.scope,'worker-wake',?1,'local_handoff',?1,'committed',r.matter_id,'{}',?2
             FROM authorized_run_slots r JOIN worker_mailbox b USING(matter_id,run_id,epoch)
             WHERE r.scope=?3 AND r.run_id=?4 AND r.epoch=?5 AND b.seq=?6 AND b.lease_generation=?7
             AND b.kind='settled' AND b.state='leased' AND b.lease_owner=?8 AND b.lease_until>?2",
            params![key,f.now,f.workspace,run,epoch,seq,generation,f.owner],
        )?)?;
        tx.commit()?;
        Ok(())
    }
}

/// A committed handoff already acked its mail atomically. Only a proven
/// local handoff can be retried without duplicating a model call.
pub(super) fn recover_unstarted_finalizers(
    db: &Connection,
    f: Fence,
    limit: usize,
) -> Result<usize> {
    let mut query = db.prepare(
        "SELECT b.run_id,b.epoch,b.seq,b.lease_generation,b.attempts FROM worker_mailbox b
        JOIN matter_results t USING(run_id,epoch,matter_id)
        WHERE b.state='leased' AND b.kind='settled' AND b.lease_until<=? AND t.workspace_id=?
          AND t.finalization_status='running'
          AND NOT EXISTS (SELECT 1 FROM turn_attempts a JOIN timeline_outbox o
             ON o.deterministic_message_id=a.input_ref AND o.target_logical_conversation_id=a.logical_conversation_id
             WHERE o.payload_json->>'surface'='autonomous_wake'
               AND o.payload_json->>'sourceMailboxRunId'=b.run_id
               AND o.payload_json->>'sourceMailboxEpoch'=b.epoch
               AND o.payload_json->>'sourceMailboxSeq'=b.seq
               AND o.payload_json->>'sourceLeaseGeneration'=b.lease_generation)
          ORDER BY b.lease_until,b.run_id LIMIT ?",
    )?;
    let rows = query
        .query_map(params![f.now, f.workspace, limit], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut recovered = 0;
    for (run, epoch, seq, generation, attempts) in rows {
        let key = hash(json!([run, epoch, seq, generation]).to_string().as_bytes());
        let mut proof = db.prepare(
            "SELECT 1 FROM control_operations WHERE scope=?1 AND principal='worker-wake'
             AND operation_id=?2 AND method='local_handoff' AND state='committed'
             AND NOT EXISTS(SELECT 1 FROM control_operations WHERE scope=?1
                AND principal='task-transport' AND operation_id=?2)",
        )?;
        if !proof.exists(params![f.workspace, key])? {
            continue;
        }
        let exhausted = attempts >= 3;
        one(db.execute("UPDATE matter_results SET finalization_status=?,version=version+1 WHERE run_id=? AND finalization_status='running'",params![if exhausted{"failed"}else{"pending"},run])?)?;
        one(db.execute("UPDATE worker_mailbox SET state=?,lease_owner=NULL,lease_until=NULL,lease_generation=lease_generation+1,version=version+1,next_due_at=? WHERE run_id=? AND epoch=? AND seq=? AND lease_generation=? AND state='leased'",params![if exhausted{"dead_letter"}else{"pending"},f.now,run,epoch,seq,generation])?)?;
        recovered += 1;
    }
    Ok(recovered)
}

impl crate::matter::MatterStore {
    /// Fail-closed reconciliation of orphaned `control_operations` rows
    /// (`state IN ('pending','unknown')`, `receipt_json IS NULL`) whose subjects
    /// have ZERO live execution (no non-settled runs, no active leases, no fenced
    /// stop-fences, no pending/unknown preparations, no active mailbox messages,
    /// and no active `ExecutionResourceStore` claims). Preserves audit history by
    /// transitioning eligible rows to `committed` with a structured receipt JSON
    /// without altering `v10/schema.sql`.
    pub fn reconcile_orphaned_control_operations(
        &self,
        scope: &str,
        now_ms: i64,
        active_claim_subjects: &std::collections::HashSet<String>,
    ) -> crate::matter::MatterStoreResult<Vec<ReconciledControlOp>> {
        use crate::matter::MatterStoreError as E;
        if !self.path.try_exists().map_err(|_| E::Unavailable)? {
            return Ok(Vec::new());
        }
        self.write(scope, |tx| {
            let Some(fence) = tx.fence else {
                return Err(E::Unavailable);
            };
            fence.check(tx.db).map_err(|_| E::Unavailable)?;
            crate::matter::erasure::check_pending(tx.db)?;
            let mut blocked = tx.db.prepare(
                "SELECT 1 FROM data_migration_markers
                   WHERE workspace_id = ?1 AND state IN ('copying','quarantined')
                 UNION ALL
                 SELECT 1 FROM legacy_map
                   WHERE workspace_id = ?1 AND disposition = 'unknown'",
            )?;
            if blocked.exists(params![scope])? {
                return Ok(Vec::new());
            }

            let mut query = tx.db.prepare(
                "SELECT c.principal, c.operation_id, c.method, COALESCE(c.subject_id, ''),
                        c.state, x.request_json
                 FROM control_operations c
                 LEFT JOIN execution_requests x
                   ON x.scope = c.scope
                  AND x.principal = c.principal
                  AND x.operation_id = c.operation_id
                 WHERE c.scope = ?1
                   AND c.state IN ('pending', 'unknown')
                   AND c.receipt_json IS NULL
                 ORDER BY c.updated_at_ms ASC",
            )?;
            let candidates: Vec<(String, String, String, String, String, Option<String>)> = query
                .query_map(params![scope], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?;

            let mut reconciled = Vec::new();
            for (principal, operation_id, method, subject_id, prev_state, request_json) in
                candidates
            {
                if subject_id.is_empty() || active_claim_subjects.contains(&subject_id) {
                    continue;
                }
                // Hard fail-closed guards: never touch any subject with any live or
                // effect_unknown run, lease, fence, preparation, or unsettled mailbox item.
                let has_live_activity: bool = tx.db.query_row(
                    "SELECT
                        EXISTS(
                            SELECT 1 FROM matter_runs
                            WHERE scope = ?1
                              AND (matter_id = ?2 OR run_id = ?2 OR session_id = ?2)
                              AND state != 'settled'
                        )
                     OR EXISTS(
                            SELECT 1 FROM matter_run_leases l
                            JOIN matter_runs r ON r.run_id = l.run_id
                            WHERE r.scope = ?1
                              AND (r.matter_id = ?2 OR r.run_id = ?2 OR r.session_id = ?2)
                              AND l.state = 'active'
                        )
                     OR EXISTS(
                            SELECT 1 FROM worker_fences f
                            LEFT JOIN matter_runs r ON r.run_id = f.run_id AND r.scope = f.scope
                            WHERE f.scope = ?1
                              AND f.fenced = 1
                              AND (f.run_id = ?2 OR f.session_id = ?2 OR r.matter_id = ?2)
                        )
                     OR EXISTS(
                            SELECT 1 FROM dispatch_preparations
                            WHERE scope = ?1
                              AND (matter_id = ?2 OR session_id = ?2 OR run_id = ?2)
                              AND state IN ('unknown', 'blocked')
                        )
                     OR EXISTS(
                            SELECT 1 FROM worker_mailbox b
                            LEFT JOIN matter_runs r ON r.run_id = b.run_id AND r.scope = ?1
                            WHERE (b.matter_id = ?2 OR b.run_id = ?2 OR r.session_id = ?2)
                              AND b.state IN ('pending', 'leased', 'unknown')
                        )",
                    params![scope, &subject_id],
                    |r| r.get(0),
                )?;
                if has_live_activity {
                    continue;
                }

                let matter_row: Option<(String, Option<String>)> = tx
                    .db
                    .query_row(
                        "SELECT status, active_run_id FROM matters
                         WHERE scope = ?1 AND matter_id = ?2",
                        params![scope, &subject_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;

                let reason: Option<&'static str> = match matter_row {
                    Some((ref status, _)) if matches!(status.as_str(), "delivered" | "cancelled") => {
                        Some("terminal_matter_orphaned_control_op")
                    }
                    Some((ref status, None))
                        if status == "pending"
                            && matches!(method.as_str(), "dispatch_run" | "project.worker.start") =>
                    {
                        let zero_runs_and_preps: bool = tx.db.query_row(
                            "SELECT NOT EXISTS(
                                SELECT 1 FROM matter_runs WHERE scope = ?1 AND matter_id = ?2
                             ) AND NOT EXISTS(
                                SELECT 1 FROM dispatch_preparations WHERE scope = ?1 AND matter_id = ?2
                             )",
                            params![scope, &subject_id],
                            |r| r.get(0),
                        )?;
                        if !zero_runs_and_preps {
                            None
                        } else {
                            let parsed_req = request_json
                                .as_deref()
                                .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
                            let is_read_only = parsed_req.as_ref().is_some_and(|req| {
                                matches!(
                                    req["executionMode"].as_str(),
                                    Some("read_only_research" | "read_only_review" | "read_only")
                                ) || req["executionContract"]["accessMode"].as_str()
                                    == Some("read_only")
                            });
                            if is_read_only {
                                Some("read_only_dispatch_never_started")
                            } else if method == "project.worker.start" {
                                Some("orphaned_start_never_prepared")
                            } else {
                                Some("orphaned_dispatch_never_prepared")
                            }
                        }
                    }
                    None if matches!(
                        method.as_str(),
                        "project.worker.stop" | "project.worker.abandon" | "stop_run"
                    ) =>
                    {
                        Some("settled_subject_orphaned_stop_op")
                    }
                    _ => None,
                };

                let Some(reason) = reason else {
                    continue;
                };
                let receipt = json!({
                    "reconciled": true,
                    "reason": reason,
                    "previousState": prev_state,
                    "reconciledAtMs": now_ms,
                })
                .to_string();
                let updated = tx.db.execute(
                    "UPDATE control_operations
                     SET state = 'committed', receipt_json = ?1, updated_at_ms = ?2
                     WHERE scope = ?3 AND principal = ?4 AND operation_id = ?5
                       AND state IN ('pending', 'unknown')
                       AND receipt_json IS NULL",
                    params![receipt, now_ms, scope, &principal, &operation_id],
                )?;
                if updated == 1 {
                    reconciled.push(ReconciledControlOp {
                        principal,
                        operation_id,
                        method,
                        subject_id,
                        reason,
                    });
                }
            }
            Ok(reconciled)
        })
    }
}
