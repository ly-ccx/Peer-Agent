use super::*;

impl NativeProjectHost {
    /// Periodic background maintenance pass: watchdog stalls/failures -> inbox, objective watch
    /// reconciliation, daily memory maintenance, optional model-backed curator, and due digest flush.
    pub async fn run_background_maintenance(
        &self,
        workspace_id: &str,
        at_iso: &str,
        model_opt: Option<&NativeModel>,
        cancel: &CancellationToken,
    ) -> Result<MaintenanceReport, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        if !self.holds_lease(workspace_id) {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => {
                    return Err(ProjectError::code("LEASE_HELD_BY_OTHER"));
                }
            }
        }
        let ws_entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?;
        let ws_path = PathBuf::from(&ws_entry.path);
        let digest_time = profile
            .extra
            .get("digestTime")
            .and_then(Value::as_str)
            .unwrap_or("09:00");

        let mut report = MaintenanceReport::default();

        let epoch = self
            .lease_epoch(workspace_id)
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        // Worker projections join matters. Without either kind of session
        // there are no plans to verify or worktrees to reclaim. A stranded
        // delivery cursor still needs reconciliation independently.
        let fg = foreground::Foreground::open(self, &profile)?;
        let mut has_matters = fg
            .kernel
            .needs_matter_maintenance(workspace_id)
            .map_err(foreground::error)?;
        let logical = fg.logical;
        drop(fg.kernel);
        if has_matters && !cancel.is_cancelled() {
            match self.self_heal_unknown_worktree_resources(workspace_id) {
                Ok(healed) => {
                    let count = healed.healed_none + healed.healed_cleaned;
                    report.self_healed_worktrees = count;
                    if count > 0
                        && let Ok(k) =
                            peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                        && let Ok(still_needed) = k.needs_matter_maintenance(workspace_id)
                    {
                        has_matters = still_needed;
                    }
                }
                Err(error) => {
                    peer_runtime::diagnostics::stderr_line(format_args!(
                        "project-host worktree-self-heal failed workspace={workspace_id} code={}",
                        error.code,
                    ));
                }
            }
        }
        let has_sessions =
            has_matters || self.supervisor.has_classic_session(workspace_id, |_| true);
        let mut plans = if has_sessions {
            self.supervisor.workspace_maintenance_plans(workspace_id)
        } else {
            Vec::new()
        };
        report.recovered_verifications =
            self.supervisor
                .recover_orphan_verifications(workspace_id, &plans, || {
                    self.holds_lease_generation(workspace_id, &epoch)
                })?;
        if report.recovered_verifications > 0 {
            plans = self.supervisor.workspace_maintenance_plans(workspace_id);
        }
        if has_matters {
            self.pump_matter_async(workspace_id, Some(&logical), cancel)
                .await;
        }
        if has_sessions
            || !self
                .inbox
                .read_cursor_document(workspace_id)
                .pending_deliveries
                .is_empty()
        {
            report.settled_deliveries = self
                .reconcile_deliveries(
                    workspace_id,
                    &logical,
                    parse_iso_ms(at_iso).unwrap_or(0),
                    true,
                    &[],
                )?
                .settled;
        }

        // 1. Watchdog & delegation facts -> inbox (deduped against supervisor terminal events)
        let wd_events = self.filter_duplicate_watchdog_events(
            workspace_id,
            self.watch_publisher
                .publish(workspace_id, &plans, at_iso, None),
        );
        if !wd_events.is_empty() {
            report.watchdog_events = wd_events.len();
            let _ = self.inbox.append(workspace_id, &wd_events)?;
        }

        // 2. Objective watches reconcile
        let (watch_due, _) = self.watches.has_due_work(workspace_id, at_iso, 60_000);
        if watch_due {
            let watch_rep = Box::pin(self.watches.reconcile_workspace(
                workspace_id,
                &ws_path,
                at_iso,
                60_000,
                model_opt,
                cancel,
            ))
            .await?;
            report.watch_observations = watch_rep.observations_recorded;
            report.watch_signals = watch_rep.signals_emitted;
        }

        // 3. Deterministic memory maintenance
        let has_memory_sources =
            crate::memory::has_maintenance_sources(&self.data_home, workspace_id);
        if has_memory_sources
            && let Ok((_gate, policy)) =
                crate::memory::policy::PolicyGate::open(&self.data_home, workspace_id)
        {
            crate::memory::purge::resume(&self.data_home, &ws_path, &policy)?;
            if policy.allows_curation() {
                if !self.workspace_busy(workspace_id)
                    && !self.inputs.has_pending(workspace_id)
                    && !plans.iter().any(|p| {
                        matches!(
                            p["delegationOrigin"]["phase"].as_str(),
                            Some("running" | "starting" | "verifying")
                        )
                    })
                {
                    let at_ms =
                        parse_iso_ms(at_iso).ok_or_else(|| ProjectError::code("invalid_time"))?;
                    if crate::memory::consolidate::has_due_work(&self.data_home, &policy, at_ms)? {
                        crate::memory::consolidate::run(
                            &self.data_home,
                            &ws_path,
                            &policy,
                            at_ms,
                            false,
                        )?;
                    }
                }
                if policy.allows_legacy_read()
                    && self
                        .memory_maintenance
                        .is_due(workspace_id, &ws_path, at_iso, digest_time)
                {
                    let maint = self.memory_maintenance.run_due(
                        workspace_id,
                        &ws_path,
                        at_iso,
                        digest_time,
                    )?;
                    report.memory_maintained_ids = maint.changed_ids;
                }
            }
        }

        // 4. Optional model-backed episodic memory curation
        if has_memory_sources
            && self
                .memory_curator
                .has_due_work(workspace_id, &ws_path, at_iso)
        {
            let cur = Box::pin(self.memory_curator.extract_due(
                workspace_id,
                &ws_path,
                at_iso,
                model_opt,
                cancel,
            ))
            .await?;
            report.curator_learned_ids = cur.learned_ids;
        }

        // 5. Due digest summary
        if self.digests.pending(workspace_id) > 0 {
            report.flushed_digest = self
                .flush_due_digest(workspace_id, at_iso, digest_time)?
                .is_some();
        }

        // 6. Throttled, non-blocking automatic GC sweep for idle terminal worktrees
        if has_sessions
            && !cancel.is_cancelled()
            && !self.workspace_busy(workspace_id)
            && !self.inputs.has_pending(workspace_id)
            && self.holds_lease_generation(workspace_id, &epoch)
        {
            let gc_now_ms = parse_iso_ms(at_iso)
                .or_else(|| parse_iso_ms(&now_iso()))
                .unwrap_or_default();
            if self.claim_worktree_gc_slot(workspace_id, gc_now_ms) {
                let supervisor = Arc::clone(&self.supervisor);
                let coordination = Arc::clone(&self.coordination);
                let ws = workspace_id.to_owned();
                let lease_epoch = epoch.clone();
                let gc_cancel = cancel.child_token();
                match tokio::task::spawn_blocking(move || {
                    supervisor.sweep_reclaimable_worktrees_controlled(
                        &ws,
                        crate::DEFAULT_WORKTREE_GC_MIN_IDLE_SECS,
                        &|| coordination.holds_generation(&ws, &lease_epoch),
                        &|| gc_cancel.is_cancelled(),
                    )
                })
                .await
                {
                    Ok(Ok(gc)) => {
                        report.reclaimed_worktrees = gc.removed_worktrees.len();
                        report.trimmed_worktree_caches = gc.trimmed_build_caches.len();
                        if !gc.removed_worktrees.is_empty()
                            || !gc.trimmed_build_caches.is_empty()
                            || gc.errors > 0
                        {
                            peer_runtime::diagnostics::stderr_line(format_args!(
                                "project-host worktree-gc workspace={workspace_id} removed={} trimmed={} skipped={} errors={}",
                                gc.removed_worktrees.len(),
                                gc.trimmed_build_caches.len(),
                                gc.skipped,
                                gc.errors,
                            ));
                        }
                    }
                    Ok(Err(error)) => {
                        peer_runtime::diagnostics::stderr_line(format_args!(
                            "project-host worktree-gc failed workspace={workspace_id} code={}",
                            error.code,
                        ));
                    }
                    Err(join_error) => {
                        peer_runtime::diagnostics::stderr_line(format_args!(
                            "project-host worktree-gc task failed workspace={workspace_id}: {join_error}",
                        ));
                    }
                }
            }
        }

        if has_matters {
            let quiesce_now_ms = parse_iso_ms(at_iso)
                .or_else(|| parse_iso_ms(&now_iso()))
                .unwrap_or_default();
            self.update_maintenance_resource_quiesce(workspace_id, quiesce_now_ms);
        } else {
            self.clear_maintenance_resource_quiesce(workspace_id);
        }

        Ok(report)
    }

    fn claim_worktree_gc_slot(&self, workspace_id: &str, now_ms: i64) -> bool {
        let Ok(mut guard) = self.worktree_gc_last_run.lock() else {
            return false;
        };
        if let Some(&last_ms) = guard.get(workspace_id)
            && now_ms >= last_ms
            && now_ms - last_ms < WORKTREE_GC_MIN_INTERVAL_MS
        {
            return false;
        }
        guard.insert(workspace_id.to_owned(), now_ms);
        true
    }
}
