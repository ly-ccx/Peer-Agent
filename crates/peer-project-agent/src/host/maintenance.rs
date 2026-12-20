use super::*;
use std::path::Component;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct MaintenanceNeed {
    pub needs_run: bool,
    pub needs_model: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnknownWorktreeSelfHealReport {
    pub scanned: usize,
    pub healed_none: usize,
    pub healed_cleaned: usize,
    pub retained_unknown: usize,
    pub errors: usize,
}

impl NativeProjectHost {
    /// Scheduling hint only. Execution rechecks ownership, registration and policy.
    pub fn maintenance_preflight(
        &self,
        ws: &str,
        at: &str,
        heartbeat: Option<&mut peer_store::matter::v10::WorkspaceHeartbeat>,
    ) -> MaintenanceNeed {
        let Some(profile) = self.profiles.read(ws).filter(BotProfile::is_active) else {
            return MaintenanceNeed::default();
        };
        let Ok(paths) = self.registry.paths() else {
            return MaintenanceNeed::default();
        };
        let Some(path) = paths.get(ws) else {
            return MaintenanceNeed::default();
        };
        let bot = profile.registration_id.as_deref().unwrap_or_default();
        let now_ms = parse_iso_ms(at)
            .or_else(|| parse_iso_ms(&now_iso()))
            .unwrap_or_default();
        let matter = match heartbeat {
            Some(h) => h.maintenance_need_detail(ws, bot),
            None => peer_store::matter::v10::WorkspaceHeartbeat::open(&self.data_home)
                .and_then(|mut h| h.maintenance_need_detail(ws, bot)),
        }
        .map(|detail| {
            if detail.has_business_work {
                true
            } else if detail.has_resource_work {
                !self.is_resource_maintenance_quiesced(ws, detail.resource_signature, now_ms)
            } else {
                false
            }
        })
        .unwrap_or(true);
        let (watch, agent) = self.watches.has_due_work(ws, at, 60_000);
        let digest = profile
            .extra
            .get("digestTime")
            .and_then(Value::as_str)
            .unwrap_or("09:00");
        let (memory, model) = self
            .memory_preflight(ws, Path::new(path), at, digest)
            .unwrap_or((true, false));
        let needs_run = watch
            || memory
            || matter
            || self.supervisor.has_classic_session(ws, |_| true)
            || !self
                .inbox
                .read_cursor_document(ws)
                .pending_deliveries
                .is_empty()
            || self.digests.pending(ws) > 0;
        MaintenanceNeed {
            needs_run,
            needs_model: agent || model,
        }
    }

    /// ADR 164 Wave D (Module D2): 4-condition safe online self-heal for migrated
    /// `run_resources.worktree_cleanup_state = 'unknown'` rows.
    ///
    /// - Condition 1 (Terminal proof) & Condition 2 (DB lease/fence/control/mailbox/checkpoint
    ///   guard) are enforced in SQL via `MaintenanceWriter::list_unknown_worktree_candidates`,
    ///   plus host live-session and `ExecutionResourceStore` active-claim checks.
    /// - Condition 3 (Physical disk proof, zero guessing):
    ///   - Branch A: `isolation == "none"` with no managed worktree path -> `'none'`.
    ///   - Branch B: `isolation == "worktree"` with validated managed worktree path under
    ///     `<data_home>/goal-plans/worktrees` where `symlink_metadata` returns `NotFound`
    ///     -> `'cleaned'`.
    ///   - Branch C: Path exists on disk, returns any non-`NotFound` I/O error, or is
    ///     missing/unmanaged -> retained as `'unknown'` (NEVER marked `'cleaned'`, NEVER deletes).
    /// - Condition 4 (Authorizer-restricted write): All updates go exclusively through
    ///   `MaintenanceWriter::update_run_resource` (cannot touch business tables or wake main Bot).
    pub fn self_heal_unknown_worktree_resources(
        &self,
        workspace_id: &str,
    ) -> Result<UnknownWorktreeSelfHealReport, ProjectError> {
        let mut writer =
            match peer_store::matter::v10::MaintenanceWriter::open_live(&self.data_home) {
                Ok(writer) => writer,
                Err(peer_store::matter::v10::Error::Invalid) => {
                    return Ok(UnknownWorktreeSelfHealReport::default());
                }
                Err(_error) => {
                    return Err(ProjectError::code("self_heal_open"));
                }
            };

        let mut report = UnknownWorktreeSelfHealReport::default();
        let mut after_run_id = String::new();
        let mut host_guards: Option<(HashSet<String>, Vec<Value>)> = None;

        loop {
            let candidates = writer
                .list_unknown_worktree_candidates(workspace_id, &after_run_id, 500)
                .map_err(|_| ProjectError::code("self_heal_query"))?;
            if candidates.is_empty() {
                break;
            }
            if let Some(last) = candidates.last() {
                after_run_id = last.run_id.clone();
            }

            let (active_sessions, active_claims) = host_guards.get_or_insert_with(|| {
                let sessions = self
                    .supervisor
                    .list_sessions(workspace_id)
                    .into_iter()
                    .filter(|s| {
                        matches!(
                            s.status.as_str(),
                            "queued"
                                | "starting"
                                | "running"
                                | "verifying"
                                | "awaiting_approval"
                                | "waiting_user"
                                | "waiting_agent"
                        )
                    })
                    .map(|s| s.session_id)
                    .collect::<HashSet<_>>();
                let claims = ExecutionResourceStore::open_existing(&self.data_home)
                    .ok()
                    .and_then(|store| store.snapshot().ok())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|claim| {
                        claim["workspaceId"].as_str() == Some(workspace_id)
                            && !matches!(claim["state"].as_str(), Some("released" | "closed"))
                    })
                    .collect::<Vec<_>>();
                (sessions, claims)
            });

            for candidate in candidates {
                report.scanned += 1;
                if active_sessions.contains(&candidate.session_id)
                    || candidate_has_active_resource_claim(
                        active_claims,
                        &candidate.run_id,
                        &candidate.session_id,
                        &candidate.matter_id,
                        None,
                    )
                {
                    report.retained_unknown += 1;
                    continue;
                }

                let Ok(resource_data) = serde_json::from_str::<Value>(&candidate.resource_json)
                else {
                    report.retained_unknown += 1;
                    continue;
                };

                let explicit_path = extract_worktree_path(&resource_data);
                if let Some(ref path_str) = explicit_path
                    && candidate_has_active_resource_claim(
                        active_claims,
                        &candidate.run_id,
                        &candidate.session_id,
                        &candidate.matter_id,
                        Some(path_str.as_str()),
                    )
                {
                    report.retained_unknown += 1;
                    continue;
                }

                // Branch A: Non-worktree settled run with no recorded worktree path.
                if candidate.isolation == "none" && explicit_path.is_none() {
                    match writer.update_run_resource(
                        &candidate.run_id,
                        candidate.resource_revision,
                        "none",
                        "self-heal:non-worktree",
                        &resource_data,
                    ) {
                        Ok(()) => report.healed_none += 1,
                        Err(peer_store::matter::v10::Error::Conflict) => {
                            report.retained_unknown += 1;
                        }
                        Err(_) => {
                            report.errors += 1;
                            report.retained_unknown += 1;
                        }
                    }
                    continue;
                }

                // Branch B & Branch C: Worktree isolation (or legacy row carrying a path).
                // Requires positive proof that EVERY managed worktree path is NotFound on disk.
                let Some(paths_to_verify) = resolve_candidate_worktree_paths(
                    &self.data_home,
                    &resource_data,
                    explicit_path,
                ) else {
                    report.retained_unknown += 1;
                    continue;
                };

                let all_proven_absent = paths_to_verify.iter().all(|path| {
                    let path_str = path.to_string_lossy();
                    if candidate_has_active_resource_claim(
                        active_claims,
                        &candidate.run_id,
                        &candidate.session_id,
                        &candidate.matter_id,
                        Some(path_str.as_ref()),
                    ) {
                        return false;
                    }
                    is_managed_worktree_path(&self.data_home, path)
                        && matches!(
                            std::fs::symlink_metadata(path),
                            Err(ref err) if err.kind() == std::io::ErrorKind::NotFound
                        )
                });

                if !all_proven_absent {
                    report.retained_unknown += 1;
                    continue;
                }

                let target_state = if candidate.isolation == "none" {
                    "none"
                } else {
                    "cleaned"
                };
                let receipt = if target_state == "none" {
                    "self-heal:non-worktree-path-absent"
                } else {
                    "self-heal:worktree-absent"
                };
                match writer.update_run_resource(
                    &candidate.run_id,
                    candidate.resource_revision,
                    target_state,
                    receipt,
                    &resource_data,
                ) {
                    Ok(()) => {
                        if target_state == "none" {
                            report.healed_none += 1;
                        } else {
                            report.healed_cleaned += 1;
                        }
                    }
                    Err(peer_store::matter::v10::Error::Conflict) => {
                        report.retained_unknown += 1;
                    }
                    Err(_) => {
                        report.errors += 1;
                        report.retained_unknown += 1;
                    }
                }
            }
        }

        Ok(report)
    }

    pub(crate) fn clear_maintenance_resource_quiesce(&self, workspace_id: &str) {
        if let Ok(mut guard) = self.maintenance_resource_quiesce.lock() {
            guard.remove(workspace_id);
        }
    }

    pub(crate) fn update_maintenance_resource_quiesce(&self, workspace_id: &str, now_ms: i64) {
        let Ok(mut guard) = self.maintenance_resource_quiesce.lock() else {
            return;
        };
        let detail = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
            .and_then(|kernel| kernel.maintenance_need_detail(workspace_id))
            .ok();
        match detail {
            Some(d) if !d.has_business_work && d.has_resource_work => {
                guard.insert(workspace_id.to_owned(), (d.resource_signature, now_ms));
            }
            _ => {
                guard.remove(workspace_id);
            }
        }
    }

    fn is_resource_maintenance_quiesced(
        &self,
        workspace_id: &str,
        signature: (i64, i64, i64),
        now_ms: i64,
    ) -> bool {
        let Ok(guard) = self.maintenance_resource_quiesce.lock() else {
            return false;
        };
        let Some(&(recorded_sig, checked_at)) = guard.get(workspace_id) else {
            return false;
        };
        recorded_sig == signature
            && now_ms >= checked_at
            && now_ms.saturating_sub(checked_at) < WORKTREE_GC_MIN_INTERVAL_MS
    }

    fn memory_preflight(
        &self,
        ws: &str,
        path: &Path,
        at: &str,
        digest: &str,
    ) -> Result<(bool, bool), ProjectError> {
        use crate::memory::{consolidate, policy::PolicyGate, purge};
        let home = &self.data_home;
        // Neither a legacy corpus nor published topics nor a governance queue.
        // Missing roots are common after cutover. Never initialize them on a tick.
        if !crate::memory::has_maintenance_sources(home, ws) {
            return Ok((false, false));
        }
        let policy = PolicyGate::preview(home, ws)?;
        let (curate, model) = self.memory_curator.due_work(&policy, at)?;
        let run = curate
            || purge::has_due_work(home, ws)?
            || (policy.allows_curation()
                && ((policy.allows_legacy_read()
                    && self.memory_maintenance.is_due(ws, path, at, digest))
                    || (!self.workspace_busy(ws)
                        && !self.inputs.has_pending(ws)
                        && consolidate::has_due_work(
                            home,
                            &policy,
                            parse_iso_ms(at).unwrap_or_default(),
                        )?)));
        Ok((run, model))
    }
}

fn candidate_has_active_resource_claim(
    claims: &[Value],
    run_id: &str,
    session_id: &str,
    matter_id: &str,
    worktree_path: Option<&str>,
) -> bool {
    claims.iter().any(|claim| {
        let exec = &claim["execution"];
        exec["runId"].as_str() == Some(run_id)
            || exec["sessionId"].as_str() == Some(session_id)
            || exec["matterId"].as_str() == Some(matter_id)
            || worktree_path.is_some_and(|path| claim["resourceRef"].as_str() == Some(path))
    })
}

fn extract_worktree_path(data: &Value) -> Option<String> {
    let candidates = [
        data.pointer("/deliveryBinding/worktreePath"),
        data.pointer("/deliveryBinding/priorWorktreePath"),
        data.pointer("/worktreeLifecycle/deliveryBinding/worktreePath"),
        data.pointer("/worktreeLifecycle/worktreeCleanup/worktreePath"),
        data.pointer("/git/worktreePath"),
        data.get("worktreePath"),
        data.get("tree"),
    ];
    for candidate in candidates.into_iter().flatten() {
        if let Some(path) = candidate.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(path.to_owned());
        }
    }
    None
}

fn is_safe_plan_id(plan_id: &str) -> bool {
    !plan_id.is_empty()
        && plan_id.len() <= 256
        && !matches!(plan_id, "." | "..")
        && plan_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

fn resolve_candidate_worktree_paths(
    data_home: &Path,
    data: &Value,
    explicit_path: Option<String>,
) -> Option<Vec<PathBuf>> {
    if let Some(path_str) = explicit_path {
        if path_str.contains('\0') {
            return None;
        }
        return Some(vec![PathBuf::from(path_str)]);
    }
    let plan_id = data
        .get("planId")
        .and_then(Value::as_str)
        .filter(|id| is_safe_plan_id(id))?;
    let plan_file = data_home.join("goal-plans").join(format!("{plan_id}.json"));
    match std::fs::symlink_metadata(&plan_file) {
        Ok(_) => {
            let bytes = std::fs::read(&plan_file).ok()?;
            let plan_json: Value = serde_json::from_slice(&bytes).ok()?;
            let path_str = extract_worktree_path(&plan_json)?;
            if path_str.contains('\0') {
                return None;
            }
            Some(vec![PathBuf::from(path_str)])
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let manager = crate::worktree::GoalWorktreeAdapter::new(data_home, None);
            let nested = manager.worktree_dir(plan_id);
            let mut paths = vec![nested.clone()];
            if let Some(parent) = nested.parent()
                && is_managed_worktree_path(data_home, parent)
            {
                paths.push(parent.to_path_buf());
            }
            Some(paths)
        }
        Err(_) => None,
    }
}

fn normalize_lexical(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || path.to_string_lossy().contains('\0') {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::Normal(seg) => out.push(seg),
            Component::ParentDir => return None,
        }
    }
    Some(out)
}

fn is_managed_worktree_path(data_home: &Path, candidate: &Path) -> bool {
    let Some(norm_candidate) = normalize_lexical(candidate) else {
        return false;
    };
    let mut roots = Vec::with_capacity(2);
    if let Some(raw_root) = normalize_lexical(&data_home.join("goal-plans").join("worktrees")) {
        roots.push(raw_root);
    }
    if let Ok(canon_home) = data_home.canonicalize()
        && let Some(canon_root) =
            normalize_lexical(&canon_home.join("goal-plans").join("worktrees"))
        && !roots.contains(&canon_root)
    {
        roots.push(canon_root);
    }
    roots.iter().any(|root| {
        norm_candidate.starts_with(root)
            && norm_candidate.components().count() > root.components().count()
    })
}
