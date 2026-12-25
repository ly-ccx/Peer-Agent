use super::*;

impl NativeProjectHost {
    /// Explicit local-user confirmation of a `result_ready` delegated session.
    pub fn confirm_session_result(
        &self,
        workspace_id: &str,
        session_id: &str,
        independent_verifier: Option<&str>,
    ) -> Result<AcceptanceDecision, ProjectError> {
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
        let decision = self.supervisor.settle_session(
            workspace_id,
            session_id,
            true,
            true,
            independent_verifier,
            true,
        )?;
        if decision.accepted_by.is_some()
            && profile.auto_handoff_on_policy_accept
            && self
                .supervisor
                .find_plan_by_session(workspace_id, session_id)
                .is_some_and(|plan| plan["delegationOrigin"]["matterId"].is_null())
        {
            let _ = self
                .supervisor
                .handoff_worktree(workspace_id, session_id, true);
        }
        Ok(decision)
    }

    /// Merge (`merge = true`) or discard (`merge = false`) an isolated session worktree.
    pub fn handoff_session_worktree(
        &self,
        workspace_id: &str,
        session_id: &str,
        merge: bool,
    ) -> Result<Value, ProjectError> {
        let _ = self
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
        if merge {
            let outcome = self
                .supervisor
                .handoff_worktree(workspace_id, session_id, true)?;
            Ok(match outcome {
                HandoffOutcome::Merged { commit_sha } => json!({
                    "action": "merge",
                    "status": "delivered",
                    "commitSha": commit_sha,
                }),
                HandoffOutcome::NothingToMerge => json!({
                    "action": "merge",
                    "status": "nothing_to_merge",
                }),
                HandoffOutcome::Stopped { reason, detail, .. } => json!({
                    "action": "merge",
                    "status": if reason == "handoff_reconciliation_required" { "reconciling" } else { "stopped" },
                    "reason": reason,
                    "detail": detail,
                }),
            })
        } else {
            let cleaned = self
                .supervisor
                .discard_worktree(workspace_id, session_id, true)?;
            Ok(json!({
                "action": "discard",
                "status": "discarded",
                "cleaned": cleaned,
            }))
        }
    }

    /// Requeue a previously user-stopped input so the next `tick` re-runs it with retry continuity.
    pub fn retry_stopped_input(
        &self,
        workspace_id: &str,
        anchor_or_input_id: &str,
    ) -> Result<bool, ProjectError> {
        self.require_held_or_acquire_lease(workspace_id)?;
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let mut fg = foreground::Foreground::open(self, &profile)?;
        let key = anchor_or_input_id.trim();
        let Some((attempt, v)) = fg
            .kernel
            .foreground_retry_target(workspace_id, &fg.bot, &fg.logical, key)
            .map_err(foreground::error)?
        else {
            return Ok(false);
        };
        let fence = fg.fence(self, workspace_id)?;
        fg.kernel
            .retry_checked(
                peer_store::matter::v10::Operation {
                    key: &format!("retry:{attempt}:{v}"),
                    fence,
                },
                &attempt,
                v,
                |a| self.revalidate_input(workspace_id, a).is_ok(),
            )
            .map_err(foreground::error)?;
        Ok(true)
    }

    /// Execute the 7-phase workspace recovery barrier (`lease` -> `inputs` -> `inbox` -> `queue` -> `tasks` -> `watch` -> `digest`).
    pub async fn recover_workspace_barrier(
        &self,
        workspace_id: &str,
        cancel: &CancellationToken,
    ) -> Result<RecoveryDiagnostic, ProjectError> {
        let profile = self.profiles.read(workspace_id);
        let digest_time = profile
            .as_ref()
            .and_then(|p| p.extra.get("digestTime").and_then(Value::as_str))
            .unwrap_or("09:00")
            .to_owned();
        let ws_path = self
            .registry
            .get(workspace_id)?
            .map(|e| PathBuf::from(e.path))
            .unwrap_or_default();

        let conv_id_opt = profile.as_ref().map(|p| self.logical_main(p)).transpose()?;

        let epoch = self.lease_epoch(workspace_id);
        self.recovery
            .run_phases(
                workspace_id,
                |ws| {
                    epoch
                        .as_deref()
                        .is_some_and(|epoch| self.holds_lease_generation(ws, epoch))
                },
                |phase, mut counts| {
                    let ws_path = ws_path.clone();
                    let digest_time = digest_time.clone();
                    let conv_id_opt = conv_id_opt.clone();
                    Box::pin(async move {
                        match phase {
                            "lease" => {
                                self.supervisor.resume_parent_erasure(workspace_id)?;
                                let _ = MatterService::new(&self.data_home).resume_memory_erasure();
                                let _ = self.coordination.ensure_snapshot(workspace_id)?;
                            }
                            // Per-turn lease expiry is owned by UnifiedScheduler. No
                            // physical conversation journal is opened during recovery.
                            "inputs" => {
                                if cancel.is_cancelled() || !self.holds_lease(workspace_id) {
                                    return Err(ProjectError::code("LEASE_REQUIRED"));
                                }
                            }
                            "inbox" => {
                                let _ = self.inbox.read_cursor(workspace_id);
                            }
                            "tasks" => {
                                self.supervisor.prepare_coordination_wakes(
                                    workspace_id,
                                    parse_iso_ms(&now_iso()).unwrap_or_default(),
                                )?;
                                self.supervisor.recover_worker_fences(workspace_id);
                                self.supervisor.recover_parent_coordination(workspace_id)?;
                                counts.recovered_sessions = Box::pin(
                                    self.supervisor
                                        .recover_workspace(workspace_id, cancel, true),
                                )
                                .await?;
                                self.recover_worker_results(workspace_id)?;
                                let _ = self.heal_stranded_answered_gates(workspace_id);
                                let _ = self.obligation_service().suspend_live(workspace_id);
                                if let Ok(resolved) = self
                                    .obligation_service()
                                    .auto_resolve_zero_effect_grants(workspace_id)
                                {
                                    counts.resolved_grants = resolved;
                                }
                                if let Some(active_claims) =
                                    crate::obligation::collect_active_claim_subjects_fail_closed(
                                        &self.data_home,
                                        workspace_id,
                                    )
                                    && let Ok(ops) =
                                        crate::supervisor::checkpoint::worker_store(&self.data_home)
                                            .reconcile_orphaned_control_operations(
                                                workspace_id,
                                                parse_iso_ms(&now_iso()).unwrap_or_default(),
                                                &active_claims,
                                            )
                                {
                                    counts.reconciled_control_ops = ops;
                                }
                                if let Some(ref conv_id) = conv_id_opt {
                                    self.pump_matter_async(workspace_id, Some(conv_id), cancel)
                                        .await;
                                    self.reconcile_deliveries(
                                        workspace_id,
                                        conv_id,
                                        parse_iso_ms(&now_iso()).unwrap_or(0),
                                        true,
                                        &[],
                                    )?;
                                    let owner = InteractiveOwner {
                                        workspace_id: workspace_id.to_owned(),
                                        conversation_id: conv_id.clone(),
                                    };
                                    let _ = self.interactive_results.reconcile_pending(&owner);
                                }
                            }
                            "watch" => {
                                let plans =
                                    self.supervisor.workspace_maintenance_plans(workspace_id);
                                let wd = self.filter_duplicate_watchdog_events(
                                    workspace_id,
                                    self.watch_publisher.publish(
                                        workspace_id,
                                        &plans,
                                        &now_iso(),
                                        None,
                                    ),
                                );
                                if !wd.is_empty() {
                                    let _ = self.inbox.append(workspace_id, &wd)?;
                                }
                                let rec = Box::pin(self.watches.reconcile_workspace(
                                    workspace_id,
                                    &ws_path,
                                    &now_iso(),
                                    60_000,
                                    None,
                                    cancel,
                                ))
                                .await?;
                                counts.watch_signals += wd.len() + rec.signals_emitted;
                            }
                            "digest" if self.digests.pending(workspace_id) > 0 => {
                                counts.flushed_digest = self
                                    .flush_due_digest(workspace_id, &now_iso(), &digest_time)?
                                    .is_some();
                            }
                            _ => {}
                        }
                        Ok(counts)
                    })
                },
            )
            .await
    }

    pub fn pending_obligation_grants(&self, workspace_id: &str) -> Vec<Value> {
        let Some(profile) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
        else {
            return Vec::new();
        };
        let Ok(fg) = foreground::Foreground::open(self, &profile) else {
            return Vec::new();
        };
        if !self.holds_lease(workspace_id) {
            return Vec::new();
        }
        self.obligation_service()
            .pending_grants(workspace_id, Some(&fg.logical))
    }

    pub fn confirm_obligation_grant(
        &self,
        workspace_id: &str,
        grant_id: &str,
        confirm: bool,
    ) -> Result<Value, ProjectError> {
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
        let svc = self.obligation_service();
        let res = if confirm {
            let out = svc.confirm_grant(
                workspace_id,
                Some(&foreground::Foreground::open(self, &profile)?.logical),
                grant_id,
            )?;
            let _ = self.inbox.append(
                workspace_id,
                &[json!({
                    "eventId": format!("obl-confirm:{grant_id}"),
                    "kind": "obligation_grant_confirmed",
                    "workspaceId": workspace_id,
                    "grantId": grant_id,
                    "at": now_iso(),
                    "payload": { "grantId": grant_id, "status": "confirmed" },
                })],
            );
            out
        } else {
            svc.revoke_grant(workspace_id, grant_id)?
        };
        Ok(res)
    }

    pub fn decide_objective_proposal(
        &self,
        workspace_id: &str,
        action_id: &str,
        approve: bool,
    ) -> Result<ObjectiveActionItem, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let conv_id = self.logical_main(&profile)?;
        if !self.holds_lease(workspace_id) {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => {
                    return Err(ProjectError::code("LEASE_HELD_BY_OTHER"));
                }
            }
        }
        let existing = self
            .objective_actions
            .get(workspace_id, action_id)
            .ok_or_else(|| ProjectError::code("objective_proposal_stale"))?;
        let obj = self
            .objectives
            .get(workspace_id, &existing.objective_id)?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let ws_entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?;
        let anchor = format!("proposal:{action_id}");
        let updated =
            self.objective_actions
                .approve(workspace_id, action_id, &obj, &anchor, !approve)?;
        if approve && updated.state == "reserved" && updated.session_id.is_none() {
            let t = &updated.input;
            let anchors: Vec<String> = t["anchorMessageIds"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .filter(|v: &Vec<String>| !v.is_empty())
                .unwrap_or_else(|| vec![obj.origin_message_id.clone()]);
            let req_caps: Vec<String> = t["requiredCapabilities"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let depends_on: Vec<String> = t["dependsOn"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let criteria: Vec<SpawnCriterion> = t
                .get("successCriteria")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let spawned = self.supervisor.spawn_session(
                SpawnSessionRequest {
                    workspace_id: workspace_id.to_owned(),
                    workspace_path: PathBuf::from(ws_entry.path),
                    parent_conversation_id: conv_id,
                    anchor_message_ids: anchors,
                    input_id: format!("obj-action-{}", updated.action_id),
                    surface: "tui".into(),
                    title: t["title"].as_str().unwrap_or(&obj.title).to_owned(),
                    brief: t["brief"].as_str().unwrap_or(&obj.outcome).to_owned(),
                    kind: t["kind"].as_str().unwrap_or("other").to_owned(),
                    read_only: t["readOnly"].as_bool().unwrap_or(true),
                    resource_tags: Vec::new(),
                    required_capabilities: req_caps,
                    success_criteria: criteria,
                    priority: t["priority"].as_str().unwrap_or("normal").to_owned(),
                    depends_on,
                    supersedes: t["supersedes"].as_str().map(str::to_owned),
                    objective_id: Some(obj.objective_id),
                    isolation: t["isolation"].as_str().unwrap_or("auto").to_owned(),
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: json!({}),
                },
                true,
            )?;
            let _ = self.objective_actions.link_session(
                workspace_id,
                action_id,
                &spawned.session_id,
            )?;
            return Ok(self
                .objective_actions
                .get(workspace_id, action_id)
                .unwrap_or(updated));
        }
        Ok(updated)
    }
}
