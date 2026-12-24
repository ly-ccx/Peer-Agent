//! Existing typed commands are admitted here. The old opener is reserved for
//! rebuilding offline snapshots and never participates in a live transaction.
use super::*;
use crate::matter::{
    MatterRead, MatterStore, MatterStoreError as E, MatterStoreResult as Stored, MatterWrite,
    erasure,
};

#[cfg(test)]
pub(in crate::matter) enum RawCommandError {
    Busy,
    Store,
}

fn is_sqlite_busy(err: &rusqlite::Error) -> bool {
    matches!(
        err.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

fn local(e: Error) -> E {
    match e {
        Error::Version(found) => E::Schema {
            found,
            supported: 10,
        },
        Error::Sql(ref sql_err) if is_sqlite_busy(sql_err) => E::Busy,
        _ => E::Unavailable,
    }
}

#[cfg(test)]
fn local_raw(e: Error) -> RawCommandError {
    match e {
        Error::Sql(ref sql_err) if is_sqlite_busy(sql_err) => RawCommandError::Busy,
        _ => RawCommandError::Store,
    }
}
impl MatterStore {
    fn home(&self) -> Stored<&Path> {
        self.path.parent().and_then(Path::parent).ok_or(E::Invalid)
    }
    pub(in crate::matter) fn kernel(&self) -> Stored<MatterKernelV10> {
        MatterKernelV10::open_live(self.home()?).map_err(local)
    }
    fn bot(&self, scope: &str) -> Stored<Option<String>> {
        let Some(lookup) = self.registration else {
            return Ok(None);
        };
        lookup(self.home()?, scope).map(Some).ok_or(E::NotFound)
    }
    #[cfg(test)]
    pub(in crate::matter) fn command_classified<T>(
        &self,
        scope: &str,
        apply: impl FnOnce(&MatterWrite<'_>) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, RawCommandError> {
        self.command_classified_inner(scope, true, apply)
    }
    #[cfg(test)]
    fn command_classified_inner<T>(
        &self,
        scope: &str,
        with_compat: bool,
        apply: impl FnOnce(&MatterWrite<'_>) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, RawCommandError> {
        let bot = self.bot(scope).map_err(|err| match err {
            E::Busy => RawCommandError::Busy,
            _ => RawCommandError::Store,
        })?;
        let mut k = MatterKernelV10::open_live(self.home().map_err(|_| RawCommandError::Store)?)
            .map_err(local_raw)?;
        let lease = crate::HostLeaseStore::new(self.home().map_err(|_| RawCommandError::Store)?)
            .inspect(scope)
            .map_err(|err| match err {
                crate::StoreError::LockBusy
                | crate::StoreError::VersionChanged
                | crate::StoreError::ReadFailed => RawCommandError::Busy,
                _ => RawCommandError::Store,
            })?
            .filter(|l| l.pid == std::process::id())
            .ok_or(RawCommandError::Store)?;
        let state = k
            .workspace_writer_state(scope)
            .map_err(local_raw)?
            .ok_or(RawCommandError::Store)?;
        let f = Fence {
            workspace: scope,
            owner: &lease.host_id,
            generation: state.generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        if with_compat {
            k.admit(bot.as_deref()).map_err(|err| match err {
                E::Busy => RawCommandError::Busy,
                _ => RawCommandError::Store,
            })?;
        }
        let tx =
            k.db.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|err| {
                    if is_sqlite_busy(&err) {
                        RawCommandError::Busy
                    } else {
                        RawCommandError::Store
                    }
                })?;
        erasure::check_pending(&tx).map_err(|err| match err {
            E::Busy => RawCommandError::Busy,
            _ => RawCommandError::Store,
        })?;
        f.check(&tx).map_err(local_raw)?;
        let started = std::time::Instant::now();
        let before = tx.total_changes();
        let result = apply(&MatterWrite {
            fence: Some(f),
            read: MatterRead {
                scope,
                version: 10,
                db: &tx,
            },
            hook: self.hook,
        })
        .map_err(|err| match err {
            E::Busy => RawCommandError::Busy,
            _ => RawCommandError::Store,
        })?;
        if tx.total_changes() != before {
            Fence {
                now: chrono::Utc::now().timestamp_millis(),
                ..f
            }
            .advance(&tx)
            .map_err(local_raw)?;
        }
        tx.commit().map_err(|err| {
            if is_sqlite_busy(&err) {
                RawCommandError::Busy
            } else {
                RawCommandError::Store
            }
        })?;
        crate::matter::observe_write(&k.db, &self.path, started.elapsed());
        Ok(result)
    }
    pub(in crate::matter) fn command<T, X: From<E>>(
        &self,
        scope: &str,
        apply: impl FnOnce(&MatterWrite<'_>) -> std::result::Result<T, X>,
    ) -> std::result::Result<T, X> {
        let home = self.home()?;
        let bot = self.bot(scope)?;
        let lease = crate::HostLeaseStore::new(home)
            .inspect(scope)
            .map_err(|_| E::Unavailable)?
            .filter(|l| l.pid == std::process::id())
            .ok_or(E::Unavailable)?;
        let _guard = cutover::writer_guard(self.path.parent().ok_or(E::Invalid)?).map_err(local)?;
        let actor = super::actor::actor_for(home).map_err(|err| match err.kind {
            super::actor::ActorErrorKind::Schema(found) => E::Schema {
                found,
                supported: 10,
            },
            super::actor::ActorErrorKind::Busy | super::actor::ActorErrorKind::Locked => E::Busy,
            _ => E::Unavailable,
        })?;
        let started = std::time::Instant::now();
        let mut outcome: Option<std::result::Result<T, X>> = None;
        let actor_res = actor.with_writer(bot.as_deref(), |conn| {
            let state: Option<i64> = conn
                .prepare_cached("SELECT generation FROM workspace_writer WHERE workspace_id=?1")
                .map_err(super::actor::ActorError::from_sql)?
                .query_row([scope], |r| r.get(0))
                .optional()
                .map_err(super::actor::ActorError::from_sql)?;
            let Some(generation) = state else {
                outcome = Some(Err(E::Unavailable.into()));
                return Ok(((), false));
            };
            let f = Fence {
                workspace: scope,
                owner: &lease.host_id,
                generation,
                now: chrono::Utc::now().timestamp_millis(),
            };
            let res: std::result::Result<(T, bool), X> = (|| {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(E::from)?;
                erasure::check_pending(&tx)?;
                f.check(&tx).map_err(local)?;
                let before = tx.total_changes();
                let result = apply(&MatterWrite {
                    fence: Some(f),
                    read: MatterRead {
                        scope,
                        version: 10,
                        db: &tx,
                    },
                    hook: self.hook,
                })?;
                let changed = tx.total_changes() != before;
                if changed {
                    Fence {
                        now: chrono::Utc::now().timestamp_millis(),
                        ..f
                    }
                    .advance(&tx)
                    .map_err(local)?;
                }
                tx.commit().map_err(E::from)?;
                if changed {
                    crate::matter::observe_write(conn, &self.path, started.elapsed());
                }
                Ok((result, changed))
            })();
            match res {
                Ok((val, changed)) => {
                    outcome = Some(Ok(val));
                    Ok(((), changed))
                }
                Err(err) => {
                    outcome = Some(Err(err));
                    Ok(((), false))
                }
            }
        });
        if let Err(err) = actor_res {
            return Err(match err.kind {
                super::actor::ActorErrorKind::Schema(found) => E::Schema {
                    found,
                    supported: 10,
                },
                super::actor::ActorErrorKind::Busy | super::actor::ActorErrorKind::Locked => {
                    E::Busy
                }
                _ => E::Unavailable,
            }
            .into());
        }
        outcome.ok_or(E::Unavailable)?
    }
    pub(in crate::matter) fn read_ro_pool<T, X: From<E>>(
        &self,
        scope: &str,
        query: impl FnOnce(Option<&MatterRead<'_>>) -> std::result::Result<T, X>,
    ) -> std::result::Result<T, X> {
        let home = self.home()?;
        let bot = match self.registration {
            Some(lookup) => match lookup(home, scope) {
                Some(id) => Some(id),
                None => {
                    let actor = super::actor::actor_for(home).map_err(|err| match err.kind {
                        super::actor::ActorErrorKind::Busy
                        | super::actor::ActorErrorKind::Locked => E::Busy,
                        _ => E::Unavailable,
                    })?;
                    actor
                        .read(|conn| {
                            erasure::check_pending(conn).map_err(|_| super::actor::ActorError {
                                kind: super::actor::ActorErrorKind::Fenced,
                                message: "erasure_pending".into(),
                            })
                        })
                        .map_err(|_| E::Unavailable)?;
                    return query(None);
                }
            },
            None => None,
        };
        let actor = match super::actor::actor_for(home) {
            Ok(a) => a,
            Err(_) => return self.read_kernel(&mut self.kernel()?, scope, query),
        };
        let mut out: Option<std::result::Result<T, X>> = None;
        let actor_res = actor.read_compat(bot.as_deref(), |conn| {
            let res: std::result::Result<T, X> = (|| {
                let tx = conn.unchecked_transaction().map_err(E::from)?;
                erasure::check_pending(&tx)?;
                query(Some(&MatterRead {
                    scope,
                    version: 10,
                    db: &tx,
                }))
            })();
            out = Some(res);
            Ok(())
        });
        if let Err(err) = actor_res {
            return Err(match err.kind {
                super::actor::ActorErrorKind::Busy | super::actor::ActorErrorKind::Locked => {
                    E::Busy
                }
                _ => E::Unavailable,
            }
            .into());
        }
        out.ok_or(E::Unavailable)?
    }
    pub(in crate::matter) fn read_kernel<T, X: From<E>>(
        &self,
        k: &mut MatterKernelV10,
        scope: &str,
        query: impl FnOnce(Option<&MatterRead<'_>>) -> std::result::Result<T, X>,
    ) -> std::result::Result<T, X> {
        let bot = match self.registration {
            Some(lookup) => match lookup(self.home()?, scope) {
                Some(id) => Some(id),
                None => {
                    let tx = k.db.transaction().map_err(E::from)?;
                    erasure::check_pending(&tx)?;
                    drop(tx);
                    return query(None);
                }
            },
            None => None,
        };
        k.admit(bot.as_deref())?;
        let tx = k.db.transaction().map_err(E::from)?;
        erasure::check_pending(&tx)?;
        query(Some(&MatterRead {
            scope,
            version: 10,
            db: &tx,
        }))
    }
}
impl MatterKernelV10 {
    pub(in crate::matter) fn bus_receipt<T>(
        &mut self,
        command: impl FnOnce(&Connection) -> Stored<T>,
    ) -> Stored<T> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        version(&tx).map_err(local)?;
        let result = command(&tx)?;
        tx.commit()?;
        Ok(result)
    }
    pub(in crate::matter::v10) fn admit(&self, bot: Option<&str>) -> Stored<()> {
        let installed: bool = self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM sqlite_temp_master WHERE type='table' AND name='caller')",
            )?
            .query_row([], |r| r.get(0))?;
        if !installed {
            self.db.execute_batch(include_str!("compat.sql"))?;
        }
        self.db.prepare_cached("DELETE FROM caller")?.execute([])?;
        if let Some(b) = bot {
            self.db
                .prepare_cached("INSERT INTO caller VALUES(?)")?
                .execute([b])?;
        }
        Ok(())
    }
    pub(in crate::matter) fn erasure_connection(&mut self) -> &mut Connection {
        &mut self.db
    }
}

fn ms(doc: &Value, key: &str) -> Stored<i64> {
    chrono::DateTime::parse_from_rfc3339(doc[key].as_str().ok_or(E::Invalid)?)
        .map(|t| t.timestamp_millis())
        .map_err(|_| E::Invalid)
}
fn optional(v: &Value) -> Option<String> {
    (!v.is_null()).then(|| v.to_string())
}
impl MatterWrite<'_> {
    pub(in crate::matter) fn create_live(&self, id: &str, number: u64, d: &Value) -> Stored<()> {
        let changed = ms(d, "lastEffectiveChangeAt")?;
        let contract = d["deliveryContract"].as_str().unwrap_or("code_patch");
        let n=self.db.execute("INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,revision,changed_at,created_at,waiting_json,delivery_json,cancel_json)
        SELECT ?,workspace_id,bot_id,logical_conversation_id,?,?,?,?,?,?,?,?,?,?,? FROM logical_conversations WHERE workspace_id=? AND bot_id=(SELECT bot FROM caller)",params![id,number,d["briefRevision"].as_u64(),d.to_string(),d["status"].as_str(),contract,d["revision"].as_u64(),changed,ms(d,"createdAt")?,optional(&d["waiting"]),optional(&d["delivery"]),json!({"reason":d["cancelReason"],"settling":d["cancelSettling"]}).to_string(),self.scope])?;
        if n != 1 {
            return Err(E::NotFound);
        }
        self.db.execute(
            "INSERT INTO matter_view_meta(matter_id,title) VALUES(?,?)",
            params![id, d["title"].as_str()],
        )?;
        Ok(())
    }
    pub(in crate::matter) fn replace_live(
        &self,
        id: &str,
        v: crate::matter::MatterVersions,
        d: &Value,
    ) -> Stored<usize> {
        let n=self.db.execute("UPDATE matters SET brief_json=?,revision=?,brief_revision=?,status=?,changed_at=?,waiting_json=?,delivery_json=?,cancel_json=? WHERE scope=? AND matter_id=? AND revision=? AND (? IS NULL OR brief_revision=?) AND owner_bot_id=(SELECT bot FROM caller)",params![d.to_string(),d["revision"].as_u64(),d["briefRevision"].as_u64(),d["status"].as_str(),ms(d,"lastEffectiveChangeAt")?,optional(&d["waiting"]),optional(&d["delivery"]),json!({"reason":d["cancelReason"],"settling":d["cancelSettling"]}).to_string(),self.scope,id,v.revision,v.brief_revision,v.brief_revision])?;
        if n == 1 {
            self.db.execute("UPDATE matter_view_meta SET title=?1,revision=revision+1 WHERE matter_id=?2 AND title<>?1",params![d["title"].as_str(),id])?;
        }
        Ok(n)
    }
}

impl MatterWrite<'_> {
    // Only the same transaction that consumed the host fence may terminate a
    // registered slot. Never use bind_worker to fabricate a terminal Run.
    pub fn apply_worker_fence(
        &self,
        id: &str,
        key: &crate::matter::worktree_fences::WorkerKey,
    ) -> Stored<bool> {
        let fence = self.worker_fence(key)?.ok_or(E::Invalid)?;
        let run_id = self.effective_fence_run_id(key)?;
        let Some(old) = self.db.query_row(
            "SELECT state FROM matter_runs WHERE scope=? AND matter_id=? AND session_id=? AND epoch=? AND run_id=?",
            params![self.scope,id,key.session_id,key.follow_up_epoch,run_id], |r| r.get::<_,String>(0)
        ).optional()? else {
            if self.db.prepare("SELECT 1 FROM matter_runs WHERE scope=? AND session_id=? AND epoch=?")?
                .exists(params![self.scope,key.session_id,key.follow_up_epoch])? {return Err(E::OperationConflict)}
            return Ok(false);
        };
        if old == "settled" {
            return Ok(false);
        }
        // An independent outcome_unknown is not an exit receipt. Leave it
        // available to the owner's separate effect reconciliation flow.
        let state = if old == "effect_unknown" {
            "effect_unknown"
        } else if fence.fenced {
            "stopping"
        } else if fence.proof.as_deref().is_some_and(|p| {
            p.starts_with("worker-stop:")
                || (fence.disposition == "abandoned"
                    && p.starts_with("owner_manual_attestation:")
                    && (p.ends_with(":no_live_process") || p.ends_with(":record_only")))
        }) {
            "settled"
        } else {
            return Err(E::Invalid);
        };
        if state != old {
            self.db.execute("UPDATE matter_runs SET state=?1,version=version+1,ended_at=CASE WHEN ?1='settled' THEN ?2 ELSE ended_at END WHERE run_id=?3 AND state=?4",
                  params![state,self.fence.ok_or(E::Unavailable)?.now,run_id,old])?;
        }
        if state == "settled" {
            self.db.execute("UPDATE matters SET active_run_id=NULL WHERE scope=? AND matter_id=? AND active_run_id=? AND NOT EXISTS(SELECT 1 FROM frozen_review_pairs WHERE primary_run=matters.active_run_id)",
                  params![self.scope,id,run_id])?;
        }
        Ok(true)
    }

    pub(in crate::matter) fn bind_worker(
        &self,
        id: &str,
        session: &str,
        epoch: u64,
        run: &Value,
    ) -> Stored<()> {
        let doc = self.get(id)?;
        let brief = doc["briefRevision"].as_u64().ok_or(E::Invalid)?;
        if run["briefRevision"]
            .as_u64()
            .is_some_and(|rev| rev != brief)
            || run["sessionId"].as_str().is_some_and(|s| s != session)
            || run["followUpEpoch"].as_u64().is_some_and(|n| n != epoch)
        {
            return Err(E::Invalid);
        }
        let state = match run["state"].as_str() {
            Some("queued" | "blocked") => "reserved",
            Some("running") => "running",
            Some("waiting") => "waiting",
            Some("stopping") => "stopping",
            Some("unknown") => "effect_unknown",
            _ => return Err(E::Invalid),
        };
        let mode = match run["executionMode"].as_str() {
            Some("write") => "write",
            Some("read_only" | "read_only_review" | "read_only_research") => "read_only",
            _ => return Err(E::Invalid),
        };
        let isolation = if run["git"]["isolation"] == "worktree" || run["isolation"] == "worktree" {
            "worktree"
        } else {
            "none"
        };
        let delivery = run["executionContract"]["deliveryContract"]
            .as_str()
            .or_else(|| run["deliveryContract"].as_str())
            .or_else(|| doc["deliveryContract"].as_str())
            .ok_or(E::Invalid)?;
        let contract = if run["executionContract"].is_object() {
            run["executionContract"].to_string()
        } else if let Some(previous) = self.execution_contract(session)? {
            previous.to_string()
        } else {
            json!({"executionMode":run["executionMode"],"isolation":isolation,"deliveryContract":delivery,"supersedesSessionId":run["supersedesSessionId"]}).to_string()
        };
        let digest = hash(contract.as_bytes());
        let attempt = run["attemptNo"].as_u64().unwrap_or(1);
        let existing:Option<(String,String,String)>=self.db.query_row("SELECT run_id,state,contract_digest FROM matter_runs WHERE scope=? AND matter_id=? AND session_id=? AND epoch=? AND attempt_no=?",params![self.scope,id,session,epoch,attempt],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let key = if let Some((key, old, original)) = existing {
            if original != digest
                || run["runId"].as_str().is_some_and(|id| id != key)
                || !self
                    .db
                    .prepare("SELECT 1 FROM authorized_run_slots WHERE run_id=?")?
                    .exists([&key])?
            {
                return Err(E::OperationConflict);
            }
            if old != state {
                if !matches!(
                    (old.as_str(), state),
                    ("reserved", "running" | "stopping")
                        | ("running", "waiting" | "stopping" | "effect_unknown")
                        | ("waiting", "running" | "stopping" | "effect_unknown")
                ) {
                    return Err(E::OperationConflict);
                }
                self.db.execute(
                    "UPDATE matter_runs SET state=?1,started_at=CASE WHEN ?1='running' THEN coalesce(started_at,?4) ELSE started_at END,version=version+1 WHERE run_id=?2 AND state=?3",
                    params![state, key, old,self.fence.ok_or(E::Unavailable)?.now],
                )?;
            }
            key
        } else {
            let key = run["runId"].as_str().map(str::to_owned).unwrap_or_else(|| {
                if epoch == 0 && attempt == 1 {
                    session.to_owned()
                } else {
                    super::id()
                }
            });
            let started = (state != "reserved")
                .then(|| &run["startedAt"])
                .and_then(Value::as_str)
                .map(|_| ms(run, "startedAt"))
                .transpose()?;
            self.db.execute(
                "INSERT INTO matter_runs VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,1,?,NULL)",
                params![
                    key, self.scope, id, brief, session, epoch, attempt, mode, isolation, delivery,
                    contract, digest, state, started
                ],
            )?;
            self.db.execute("INSERT INTO run_resources(run_id,worktree_cleanup_state,resource_json) VALUES(?,?,?)",params![key,if isolation=="worktree"{"live"}else{"none"},run.to_string()])?;
            key
        };
        if self
            .db
            .prepare(
                "SELECT 1 FROM frozen_review_pairs WHERE scope=? AND matter_id=? AND review_run=?",
            )?
            .exists(params![self.scope, id, key])?
        {
            return Ok(());
        }
        if run["executionMode"]=="read_only_review" && self.db.prepare(
            "SELECT 1 FROM matters m JOIN matter_runs p ON p.run_id=m.active_run_id WHERE m.scope=? AND m.matter_id=? AND p.execution_mode='write' AND p.state IN ('reserved','running','waiting')"
        )?.exists(params![self.scope,id])? {
            let n=self.db.execute("INSERT INTO frozen_review_pairs
              SELECT m.scope,m.matter_id,m.brief_revision,p.run_id,p.session_id,p.epoch,p.attempt_no,r.run_id,r.session_id,r.epoch,r.attempt_no,
              r.contract_json->>'base_ref',x.resource_json->>'$.deliveryBinding.worktreePath',y.resource_json->>'$.deliveryBinding.worktreePath'
              FROM matters m JOIN matter_runs p ON p.run_id=m.active_run_id JOIN matter_runs r ON r.run_id=?
              JOIN run_resources x ON x.run_id=p.run_id JOIN run_resources y ON y.run_id=r.run_id
              WHERE m.scope=? AND m.matter_id=? AND EXISTS(SELECT 1 FROM dispatch_preparations d WHERE d.scope=m.scope AND d.matter_id=m.matter_id
              AND d.session_id=r.session_id AND d.epoch=r.epoch AND d.attempt_no=r.attempt_no AND d.state='unknown')",
              params![key,self.scope,id])?;
            if n!=1 {return Err(E::OperationConflict)}
            return Ok(());
        }
        if self.db.prepare("SELECT 1 FROM frozen_review_pairs WHERE scope=? AND matter_id=? AND primary_run!=?")?.exists(params![self.scope,id,key])? {
            // No pointer replacement may orphan the parallel Worker or
            // discard its settled, still unacknowledged task turn.
            if self.db.execute("DELETE FROM frozen_review_pairs WHERE scope=? AND matter_id=?
                AND NOT EXISTS(SELECT 1 FROM matter_runs r WHERE r.run_id IN (primary_run,review_run)
                  AND (r.state!='settled' OR EXISTS(SELECT 1 FROM worker_mailbox b WHERE b.run_id=r.run_id AND b.kind IN ('question','settled') AND b.state NOT IN ('acked','cancelled'))))",params![self.scope,id])?!=1{return Err(E::OperationConflict)}
        }
        self.db.execute(
            "UPDATE matters SET active_run_id=? WHERE scope=? AND matter_id=? AND brief_revision=?",
            params![key, self.scope, id, brief],
        )?;
        Ok(())
    }
}

impl MatterRead<'_> {
    pub fn current_result(&self, matter: &str, result: &str) -> Stored<bool> {
        Ok(self.db.prepare("SELECT 1 FROM matter_results t JOIN authorized_run_slots a USING(run_id)
        JOIN worker_plan_heads h USING(run_id) JOIN matter_documents m ON m.matter_id=t.matter_id AND m.scope=t.workspace_id
        WHERE t.workspace_id=? AND t.matter_id=? AND t.result_id=? AND a.state='settled' AND t.brief_revision=m.brief_revision
        AND ((t.verification_status='passed' AND t.verification_json->>'$.deterministic_gate.state'='passed'
              AND (t.verification_json->>'$.semantic_verification.state' IN ('passed','skipped')
                   OR json_type(t.verification_json,'$.semantic_verification')='null'))
          OR (t.verification_status='skipped' AND (json_type(t.verification_json)='null' OR
              (t.verification_json->>'$.deterministic_gate.state'='passed' AND t.verification_json->>'$.semantic_verification.state'='skipped'))))
        AND t.finalization_status NOT IN ('unknown','superseded') AND NOT EXISTS(SELECT 1 FROM review_leases l WHERE l.result_id=t.result_id AND l.state!='completed')")?.exists(params![self.scope,matter,result])?)
    }
    pub fn is_live_worker_slot(
        &self,
        matter: &str,
        session: &str,
        epoch: u64,
        run: &str,
    ) -> Stored<bool> {
        Ok(self.db.prepare("SELECT 1 FROM authorized_run_slots r JOIN worker_plan_heads h USING(run_id)
             JOIN matter_documents m USING(scope,matter_id)
             WHERE r.scope=? AND r.matter_id=? AND r.session_id=? AND r.epoch=? AND r.run_id=?
               AND r.state IN ('reserved','running','waiting') AND m.status IN ('in_progress','waiting')
               AND coalesce(m.document->>'$.pendingHandoff.phase','')!='stopping_old'")?
             .exists(params![self.scope,matter,session,epoch,run])?)
    }
    /// A supervised cancellation may have consumed exactly one revision before
    /// the outer command resumes. Never accept an intervening user mutation.
    pub fn reservation_cancelled_at(&self, id: &str, run: &str, revision: u64) -> Stored<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM matter_documents m JOIN matter_activities a ON a.matter_id=m.matter_id AND a.seq=m.activity_seq
            JOIN control_operations c ON c.scope=m.scope AND c.principal='worker-terminal' AND c.operation_id=a.payload_json->>'ref'
            WHERE m.scope=? AND m.matter_id=? AND m.revision=? AND m.active_run_id IS NULL AND a.projection_kind='reservation_cancelled'
            AND c.receipt_json->>'$[0].run'=? AND c.subject_id=m.matter_id AND c.state='committed')",
            params![self.scope,id,revision,run],|r|r.get(0))?)
    }
}

impl MatterWrite<'_> {
    pub fn detach_settled_run(&self, id: &str, run: &str) -> Stored<()> {
        if self.db.execute("UPDATE matters SET active_run_id=NULL WHERE scope=? AND matter_id=? AND active_run_id=?
            AND NOT EXISTS(SELECT 1 FROM frozen_review_pairs p WHERE p.primary_run=matters.active_run_id) AND EXISTS(SELECT 1 FROM matter_runs WHERE run_id=? AND state='settled')",params![self.scope,id,run,run])?!=1{return Err(E::OperationConflict)}
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r43_command_classified_maps_busy_and_locked_without_fence_loss() {
        assert!(is_sqlite_busy(&rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            None,
        )));
        assert!(is_sqlite_busy(&rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_LOCKED),
            None,
        )));
        assert!(matches!(
            local_raw(Error::Sql(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            ))),
            RawCommandError::Busy
        ));
        assert!(matches!(
            local_raw(Error::Sql(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_LOCKED),
                None,
            ))),
            RawCommandError::Busy
        ));
        assert!(matches!(local_raw(Error::Fenced), RawCommandError::Store));
        assert!(matches!(
            local(Error::Sql(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            ))),
            E::Busy
        ));
        assert!(matches!(
            E::from(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            )),
            E::Busy
        ));
    }

    #[test]
    fn r43_command_classified_real_sqlite_busy_in_apply_returns_busy() {
        let dir = tempfile::tempdir().unwrap();
        let store = MatterStore::new(dir.path());
        let home = dir.path();
        let scope = "ws-busy";
        let runtime = home.join("project-runtime");
        std::fs::create_dir_all(runtime.join(scope)).unwrap();
        // Acquire a host lease for current pid so we reach `k.admit` and `apply`.
        let identity = crate::HostIdentity::new(
            "host-1",
            crate::HostSurface::Desktop,
            std::process::id(),
            "0.2",
        )
        .unwrap();
        let _token = match crate::HostLeaseStore::new(home)
            .acquire(scope, &identity, chrono::Utc::now().timestamp_millis())
            .unwrap()
        {
            crate::AcquireLease::Acquired { token, .. } => token,
            _ => panic!("expected acquired"),
        };
        let k = MatterKernelV10::open_isolated(&runtime).unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        k.db.execute(
            "INSERT INTO workspace_writer(workspace_id,owner,generation,mode,lease_until,projection_seq) VALUES(?, 'host-1', 1, 'active', ?, 0)",
            params![scope, now + 60_000],
        )
        .unwrap();
        drop(k);
        // Move isolated candidate to live path only if not already present.
        let candidate = runtime.join("candidate.sqlite");
        let live = runtime.join("matters.sqlite");
        if candidate.exists() && !live.exists() {
            std::fs::rename(&candidate, &live).unwrap();
        }
        // 1. Real SQLITE_BUSY returned from `apply` -> RawCommandError::Busy.
        let res: std::result::Result<(), RawCommandError> = store.command_classified(scope, |_| {
            Err(E::from(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            )))
        });
        assert!(matches!(res, Err(RawCommandError::Busy)));

        // 2. Real external IMMEDIATE write lock held while heartbeat runs (no compat) -> TransientBusy.
        let locker = Connection::open(&live).unwrap();
        locker
            .busy_timeout(std::time::Duration::from_millis(50))
            .unwrap();
        locker.execute_batch("BEGIN IMMEDIATE").unwrap();
        let status = store.heartbeat_run_lease_status(scope, "missing-run", 1, now);
        assert_eq!(status, crate::matter::LeaseBeatStatus::TransientBusy);
        locker.execute_batch("ROLLBACK").unwrap();
    }
}
