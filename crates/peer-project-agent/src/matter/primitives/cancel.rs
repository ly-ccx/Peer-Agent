use super::*;

impl MatterService {
    fn stop_active_run_if_live(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        matter_id: &str,
        run_id: &str,
        reason: &str,
        holds_lease: bool,
    ) -> bool {
        let mut stopped_live = false;
        if let Some(plan) = supervisor.find_plan_by_session(scope, run_id) {
            let status = crate::supervisor::derive_session_status(&plan);
            if !matches!(status.as_str(), "cancelled" | "accepted" | "superseded")
                && supervisor
                    .cancel_session_by_agent(scope, run_id, reason, holds_lease)
                    .is_ok()
            {
                stopped_live = true;
            }
        }
        let mut meta = self.meta(matter_id, run_id);
        meta["closed"] = json!(true);
        let _ = MatterFiles::new(&self.home).write_run_meta(matter_id, run_id, &meta.to_string());
        self.release_active_lease(scope, matter_id, Some(run_id));
        stopped_live
    }

    pub fn resolve_supervised(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        holds_lease: bool,
        conversation: &str,
        args: &Value,
    ) -> Result<Value> {
        if args["outcome"] == "done" {
            let bound = self.read(scope, |read| match read {
                Some(read) => match read.get(conversation) {
                    Ok(_) => Ok(true),
                    Err(MatterStoreError::NotFound) => Ok(false),
                    Err(error) => Err(error.into()),
                },
                None => Ok(false),
            })?;
            if bound {
                let requested = self.resolve_matter_id(scope, required_text(args, "matterId")?);
                match requested {
                    Ok(id) if id == conversation => {}
                    Ok(_) | Err(MatterError::Store(MatterStoreError::NotFound)) => {
                        return Err(MatterError::Rejected("CROSS_MATTER_FORBIDDEN"));
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        self.resolve_supervised_with_fingerprint(supervisor, scope, holds_lease, args, None, false)
    }

    fn resolve_supervised_with_fingerprint(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        holds_lease: bool,
        args: &Value,
        fingerprint_override: Option<Value>,
        force: bool,
    ) -> Result<Value> {
        let raw_id = required_text(args, "matterId")?;
        let id = self.resolve_matter_id(scope, raw_id)?;
        let mut resolved = args.clone();
        resolved["matterId"] = json!(id);
        if resolved["outcome"] == "done" {
            return self.resolve_reviewed_candidate(supervisor, scope, holds_lease, &id, &resolved);
        }
        if resolved["outcome"].as_str() == Some("cancelled") {
            let operation = required_text(&resolved, "operationId")?;
            validate_key(operation)?;
            let summary = required_text(&resolved, "summary")?;
            validate_text(summary, MAX_TEXT)?;
            let expected = resolved["expectedRevision"].as_u64().ok_or_else(invalid)?;
            let cleanup = resolved["cleanupWorktree"].as_bool().unwrap_or(false);
            let fingerprint = fingerprint_override
                .clone()
                .unwrap_or_else(|| json!(["resolve", id, expected, "cancelled", summary, cleanup]));
            if let Some(receipt) = self.replay(scope, operation, &fingerprint)? {
                return Ok(receipt);
            }
            let doc = self.store.read(scope, |read| {
                read.ok_or(MatterStoreError::NotFound)?.get(&id)
            })?;
            if doc["revision"].as_u64() != Some(expected) {
                return Err(MatterError::Store(MatterStoreError::RevisionConflict {
                    revision: doc["revision"].as_u64().unwrap_or_default(),
                    brief_revision: doc["briefRevision"].as_u64().unwrap_or_default(),
                }));
            }
            if doc["status"] != "delivered"
                && doc["lifecycleState"] != "done"
                && self.store.read(scope, |r| {
                    let tx = r.ok_or(MatterStoreError::NotFound)?;
                    Ok::<_, MatterStoreError>(
                        tx.has_unreconciled_fence(&id)?
                            || tx.runs(&id, 0, 100, true)?.iter().any(|r| {
                                matches!(
                                    r["state"].as_str(),
                                    Some("running" | "waiting" | "unknown" | "stopping")
                                )
                            }),
                    )
                })?
            {
                let op = Operation {
                    scope,
                    id: operation,
                    actor: Actor::Host,
                    memory_refs: &[],
                };
                let commit = self.store.mutate(
                    scope,
                    operation,
                    &fingerprint,
                    |tx| -> Result<_> {
                        let mut doc = tx.get(&id)?;
                        let versions = current_versions(&doc);
                        if versions.revision != expected {
                            return Err(MatterStoreError::RevisionConflict {
                                revision: versions.revision,
                                brief_revision: versions.brief_revision.unwrap_or_default(),
                            }
                            .into());
                        }
                        if doc["cancelSettling"] != true {
                            tx.cancel_pending_notices(&id)?;
                            tx.cancel_blocked_preparations(&id)?;
                            doc["cancelledRunId"] = doc["activeRunId"].clone();
                            doc["cancelReason"] = json!(summary);
                            decision_gate::clear_marker(&mut doc);
                            finalize_cancel(&mut doc)?;
                            doc["cancelSettling"] = json!(true);
                            let activity = op.record(
                                tx,
                                &doc,
                                "status_changed",
                                summary,
                                json!({"cancelSettling":true}),
                            )?;
                            tx.request_stop(&id, &activity.activity_id)?;
                            bump(&mut doc, true);
                            tx.replace(&id, versions, &doc)?;
                        }
                        let mut response = cancel_ack(&doc);
                        response["scope"] = json!("matter");
                        response["lifecycleState"] = json!("cancelled");
                        response["fenced"] = json!(tx.has_unreconciled_fence(&id)?);
                        if cleanup {
                            response["worktreeCleanup"] =
                                json!({"cleaned":false,"reason":"worktree_cleanup_not_admitted"});
                            response["worktree"] = response["worktreeCleanup"].clone();
                        }
                        Ok(response)
                    },
                )?;
                let _ = self.reconcile_controls(supervisor, scope);
                return Ok(commit.receipt);
            }
            if doc["status"] != "delivered"
                && doc["lifecycleState"] != "done"
                && let Some(run_id) = self.active_run_id(scope, &id)?
                && self.stop_active_run_if_live(
                    supervisor,
                    scope,
                    &id,
                    &run_id,
                    summary,
                    holds_lease,
                )
                && self.store.read(scope, |read| {
                    read.ok_or(MatterStoreError::NotFound)?
                        .reservation_cancelled_at(&id, &run_id, expected + 1)
                })?
            {
                resolved["expectedRevision"] = json!(expected + 1);
            }
        }
        let retire_branch = fingerprint_override.as_ref().map(|_| force);
        self.matter_resolve_with_fingerprint(
            scope,
            &resolved,
            fingerprint_override,
            Some(CleanupAuthority {
                supervisor,
                holds_lease,
                retire_branch,
            }),
        )
    }

    pub fn cancel_supervised(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        holds_lease: bool,
        args: &Value,
    ) -> Result<Value> {
        let raw_id = required_text(args, "matterId")?;
        let id = self.resolve_matter_id(scope, raw_id)?;
        let operation = required_text(args, "operationId")?;
        validate_key(operation)?;
        let reason = required_text(args, "reason")?;
        validate_text(reason, MAX_TEXT)?;
        let cancel_scope = args["scope"].as_str().unwrap_or("matter");
        if !matches!(cancel_scope, "matter" | "run_only") {
            return Err(invalid());
        }
        let expected_opt = match args.get("expectedRevision") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_u64().ok_or_else(invalid)?),
        };
        let (cleanup, force) = cancel_cleanup_flags(args)?;
        if force && !holds_lease {
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        if cancel_scope == "run_only" {
            let fingerprint = json!(["cancel-run", id, reason]);
            if let Some(receipt) = self.replay(scope, operation, &fingerprint)? {
                return Ok(receipt);
            }
            let doc = self.store.read(scope, |read| {
                read.ok_or(MatterStoreError::NotFound)?.get(&id)
            })?;
            if let Some(expected) = expected_opt
                && doc["revision"].as_u64() != Some(expected)
            {
                return Err(MatterError::Store(MatterStoreError::RevisionConflict {
                    revision: doc["revision"].as_u64().unwrap_or_default(),
                    brief_revision: doc["briefRevision"].as_u64().unwrap_or_default(),
                }));
            }
            let mut active = self.active_run_id(scope, &id)?;
            if !holds_lease {
                return Err(MatterError::Rejected("LEASE_REQUIRED"));
            }
            let runs = self.store.read(scope, |r| {
                r.ok_or(MatterStoreError::NotFound)?.runs(&id, 0, 2, true)
            })?;
            if active.is_none() {
                if runs.len() > 1 {
                    return Err(MatterError::Rejected("VERSION_CONFLICT"));
                }
                active = runs
                    .first()
                    .and_then(|r| r["sessionId"].as_str())
                    .map(str::to_owned);
            }
            if let Some(run_id) = active.as_deref() {
                let meta = self.meta(&id, run_id);
                let session = meta["sessionId"].as_str().unwrap_or(run_id);
                let plan = supervisor
                    .find_plan_by_session(scope, session)
                    .filter(|p| p["delegationOrigin"]["matterId"] == id)
                    .ok_or(MatterError::Rejected("OUTCOME_UNKNOWN"))?;
                let view = supervisor
                    .worker_view(&plan)
                    .map_err(MatterError::RuntimeRejected)?;
                if meta["epoch"]
                    .as_u64()
                    .is_some_and(|e| view["followUpEpoch"] != e)
                    || runs
                        .iter()
                        .find(|r| r["sessionId"] == session)
                        .is_some_and(|r| r["followUpEpoch"] != view["followUpEpoch"])
                {
                    return Err(MatterError::Rejected("VERSION_CONFLICT"));
                }
                if runs
                    .iter()
                    .any(|r| r["sessionId"] == session && r["state"] == "queued")
                {
                    let worker = supervisor
                        .cancel_bound_reservation(scope, &plan, operation, reason)
                        .map_err(MatterError::RuntimeRejected)?;
                    let current = self
                        .store
                        .read(scope, |r| r.ok_or(MatterStoreError::NotFound)?.get(&id))?;
                    return self.remember(scope,operation,&fingerprint,json!({"ok":true,"deduped":false,"scope":"run_only","matterId":id,"worker":worker,"stoppedLive":false,"cancelledRunId":run_id,"revision":current["revision"],"status":current["status"]}));
                }
                let worker = supervisor
                    .stop_worker(
                        scope,
                        &view,
                        view["version"].as_u64().ok_or_else(invalid)?,
                        reason,
                        false,
                    )
                    .map_err(MatterError::RuntimeRejected)?;
                let stopped_live = worker["disposition"] == "stopped";
                let current = self
                    .store
                    .read(scope, |r| r.ok_or(MatterStoreError::NotFound)?.get(&id))?;
                return self.remember(scope,operation,&fingerprint,json!({"ok":true,"deduped":false,"scope":"run_only","matterId":id,"worker":worker,"stoppedLive":stopped_live,"cancelledRunId":stopped_live.then_some(run_id),"revision":current["revision"],"status":current["status"],"lifecycleState":current["lifecycleState"]}));
            }
            let detail = self.get(scope, &id, &DetailPage::default())?;
            return self.remember(
                scope,
                operation,
                &fingerprint,
                json!({
                    "ok": true,
                    "deduped": false,
                    "matterId": id,
                    "scope": "run_only",
                    "cancelledRunId": null,
                    "stoppedLive": false,
                    "lifecycleState": detail["matter"]["lifecycleState"],
                    "status": detail["matter"]["status"],
                    "revision": detail["matter"]["revision"],
                }),
            );
        }
        let fingerprint = if force {
            json!(["cancel-matter", id, expected_opt, reason, cleanup, force])
        } else {
            // Keep existing operation receipts replayable across upgrades.
            json!(["cancel-matter", id, expected_opt, reason, cleanup])
        };
        if let Some(receipt) = self.replay(scope, operation, &fingerprint)? {
            return Ok(receipt);
        }
        let revision = match expected_opt {
            Some(rev) => rev,
            None => {
                let doc = self.store.read(scope, |read| {
                    read.ok_or(MatterStoreError::NotFound)?.get(&id)
                })?;
                doc["revision"].as_u64().ok_or_else(invalid)?
            }
        };
        let resolve_args = json!({
            "matterId": id,
            "operationId": operation,
            "expectedRevision": revision,
            "outcome": "cancelled",
            "summary": reason,
            "cleanupWorktree": cleanup,
        });
        self.resolve_supervised_with_fingerprint(
            supervisor,
            scope,
            holds_lease,
            &resolve_args,
            Some(fingerprint),
            force,
        )
    }
}
