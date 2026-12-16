//! Bounded background GC sweep for idle terminal managed worktrees:
//! - Path A: safely remove fully eligible (`SAFE`, `decision == "remove"`) terminal worktrees
//!   through the existing audited `git worktree remove` operation while preserving task
//!   branch refs whenever `branchWillBeRetained == true`.
//! - Path B: shrink git-ignored top-level `target/` build caches inside retained terminal
//!   worktrees without touching any tracked or untracked files.
use super::*;

pub const DEFAULT_WORKTREE_GC_MIN_IDLE_SECS: u64 = 30 * 60;
const WORKTREE_GC_MAX_ACTIONS_PER_SWEEP: usize = 8;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeGcSweepReport {
    pub scanned: usize,
    pub removed_worktrees: Vec<String>,
    pub trimmed_build_caches: Vec<String>,
    pub skipped: usize,
    pub errors: usize,
}

fn past_grace_period(updated_at: &Value, now_ms: i64, min_idle_secs: u64) -> bool {
    let Some(updated_ms) = updated_at.as_str().and_then(crate::parse_iso_ms) else {
        return false;
    };
    if min_idle_secs == 0 {
        return true;
    }
    now_ms >= updated_ms && (now_ms - updated_ms) as u64 >= min_idle_secs.saturating_mul(1000)
}

impl SessionSupervisor {
    /// Bounded automatic reclamation for idle terminal managed worktrees in `workspace_id`.
    pub fn sweep_reclaimable_worktrees(
        &self,
        workspace_id: &str,
        holds_lease: bool,
        min_idle_secs: u64,
    ) -> Result<WorktreeGcSweepReport, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        self.sweep_reclaimable_worktrees_inner(
            workspace_id,
            min_idle_secs,
            WORKTREE_GC_MAX_ACTIONS_PER_SWEEP,
            &|| true,
            &|| false,
        )
    }

    pub(crate) fn sweep_reclaimable_worktrees_controlled(
        &self,
        workspace_id: &str,
        min_idle_secs: u64,
        owns_lease: &(dyn Fn() -> bool + Sync),
        is_cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<WorktreeGcSweepReport, ProjectError> {
        if !owns_lease() {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        self.sweep_reclaimable_worktrees_inner(
            workspace_id,
            min_idle_secs,
            WORKTREE_GC_MAX_ACTIONS_PER_SWEEP,
            owns_lease,
            is_cancelled,
        )
    }

    fn sweep_reclaimable_worktrees_inner(
        &self,
        workspace_id: &str,
        min_idle_secs: u64,
        max_actions: usize,
        owns_lease: &(dyn Fn() -> bool + Sync),
        is_cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<WorktreeGcSweepReport, ProjectError> {
        let mut report = WorktreeGcSweepReport::default();
        let mut candidates: Vec<(i64, String)> = self
            .list_workspace_plans(workspace_id)
            .into_iter()
            .filter_map(|plan| {
                if plan["delegationOrigin"]["workspaceId"] != workspace_id
                    || plan["worktreeCleanup"]["status"] == "cleaned"
                    || !plan["deliveryBinding"]["worktreePath"]
                        .as_str()
                        .is_some_and(|path| !path.is_empty())
                {
                    return None;
                }
                let plan_id = plan["planId"].as_str()?.to_owned();
                let updated_ms = plan["updatedAt"]
                    .as_str()
                    .and_then(crate::parse_iso_ms)
                    .unwrap_or(i64::MAX);
                Some((updated_ms, plan_id))
            })
            .collect();
        // Process the oldest idle worktrees first when bounded by `max_actions`.
        candidates.sort();
        let now_ms = crate::parse_iso_ms(&now_iso()).unwrap_or_default();
        let mut actions = 0usize;

        for (_, plan_id) in candidates {
            if actions >= max_actions || is_cancelled() || !owns_lease() {
                break;
            }
            report.scanned += 1;
            let staged_to_delete = {
                let _transition = self.transition_lock()?;
                if is_cancelled() || !owns_lease() {
                    break;
                }
                let Ok(mut plan) = self.read_plan(&plan_id) else {
                    report.skipped += 1;
                    continue;
                };
                if self.load_worktree_state(&mut plan).is_err() {
                    report.errors += 1;
                    continue;
                }
                if plan["delegationOrigin"]["workspaceId"] != workspace_id
                    || plan["worktreeCleanup"]["status"] == "cleaned"
                    || !plan["worktreeOperation"].is_null()
                    || !past_grace_period(&plan["updatedAt"], now_ms, min_idle_secs)
                {
                    report.skipped += 1;
                    continue;
                }
                let Some(worktree_path) = plan["deliveryBinding"]["worktreePath"]
                    .as_str()
                    .filter(|p| !p.is_empty())
                else {
                    report.skipped += 1;
                    continue;
                };
                if !Path::new(worktree_path).exists() {
                    report.skipped += 1;
                    continue;
                }
                if self.authorize_plan(&plan).is_err() {
                    report.skipped += 1;
                    continue;
                }
                let snapshot =
                    match self.snapshot_for_policy(&plan, peer_protocol::orchestration::SAFE, true)
                    {
                        Ok(snapshot) => snapshot,
                        Err(_) => {
                            report.errors += 1;
                            continue;
                        }
                    };
                if snapshot["decision"] == "remove" {
                    match self.auto_gc_remove_worktree(&mut plan, &plan_id, &snapshot) {
                        Ok(true) => {
                            report.removed_worktrees.push(plan_id.clone());
                            actions += 1;
                        }
                        Ok(false) => report.skipped += 1,
                        Err(_) => report.errors += 1,
                    }
                    None
                } else {
                    match self.auto_gc_stage_target_cache(&plan, &plan_id) {
                        Ok(Some(staging)) => Some(staging),
                        Ok(None) => {
                            report.skipped += 1;
                            None
                        }
                        Err(_) => {
                            report.errors += 1;
                            None
                        }
                    }
                }
            };
            // Delete staged build caches completely lock-free so foreground user
            // operations never wait on large `target/` removal.
            if let Some(staging) = staged_to_delete {
                match fs::remove_dir_all(&staging) {
                    Ok(()) => {
                        report.trimmed_build_caches.push(plan_id.clone());
                        actions += 1;
                    }
                    Err(_) => {
                        report.errors += 1;
                    }
                }
            }
            self.worktrees.cleanup_staged_gc_targets(&plan_id);
        }
        Ok(report)
    }

    fn auto_gc_remove_worktree(
        &self,
        plan: &mut Value,
        plan_id: &str,
        snapshot: &Value,
    ) -> Result<bool, ProjectError> {
        let Some(handle) = self.worktree_handle_from_plan(plan, true)? else {
            return Ok(false);
        };
        let common = GoalWorktreeAdapter::canonical_common(&handle)?;
        let _common = match self.worktrees.common_lock(&common) {
            Ok(lock) => lock,
            Err(error) if error.code == "worktree_resource_busy" => return Ok(false),
            Err(error) => return Err(error),
        };
        if self.other_pending_operation(plan, &common) {
            return Ok(false);
        }
        if self.snapshot_for_policy(plan, peer_protocol::orchestration::SAFE, true)? != *snapshot {
            return Ok(false);
        }
        let ignored = if snapshot["git"]["ignoredFilesCount"] != 0 {
            let Some(digest) = snapshot["git"]["ignoredDigest"].as_str() else {
                return Ok(false);
            };
            Some(digest.to_owned())
        } else {
            None
        };
        let allow_ignored = ignored.is_some();
        let mut cleanup = self.worktrees.plan_matter_cleanup(
            &handle,
            plan_id,
            Some(false),
            None,
            None,
            ignored,
        )?;
        cleanup.allow_ignored = allow_ignored;
        cleanup.discard = false;
        let changed_files = self.worktrees.changed_files(&handle);
        let operation = WorktreeOperation {
            operation_id: format!("auto-gc-{}", uuid::Uuid::new_v4()),
            binding_identity: sha256_json(&plan["deliveryBinding"]),
            repo_common_dir: common.clone(),
            generation: operation_generation(plan),
            started_at: now_iso(),
            action: WorktreeAction::Cleanup {
                cleanup,
                changed_files,
            },
            dispatch_allowed: false,
            merge_process_stopped: false,
            verified_receipt: None,
        };
        plan["worktreeOperation"] = json!(operation);
        self.persist_worktree_state(plan, None)?;
        if !self.reserve_worktree_operation(plan, &[&handle.worktree_path, &common])? {
            self.finish_worktree_operation(
                plan,
                &json!({
                    "status":"blocked",
                    "reason":"worktree_resource_busy",
                    "updatedAt":now_iso(),
                }),
            )?;
            return Ok(false);
        }
        let mut original = plan.clone();
        original["worktreeOperation"] = Value::Null;
        if self.snapshot_for_policy(&original, peer_protocol::orchestration::SAFE, false)?
            != *snapshot
        {
            self.finish_worktree_operation(
                plan,
                &json!({
                    "status":"blocked",
                    "reason":"VERSION_CONFLICT",
                    "updatedAt":now_iso(),
                }),
            )?;
            return Ok(false);
        }
        self.allow_worktree_dispatch(plan)?;
        self.reconcile_cleanup(plan, &handle)?;
        Ok(true)
    }

    fn auto_gc_stage_target_cache(
        &self,
        plan: &Value,
        plan_id: &str,
    ) -> Result<Option<PathBuf>, ProjectError> {
        if !session_execution_ended(plan)
            || self.has_live_host_execution(plan)
            || self.paused_or_unknown_write(plan)?
            || !plan["worktreeOperation"].is_null()
            || self.authorize_plan(plan).is_err()
        {
            return Ok(None);
        }
        if self
            .process_group(plan)
            .is_some_and(|processes| processes.members().is_none_or(|m| !m.is_empty()))
        {
            return Ok(None);
        }
        let Some(handle) = self.worktree_handle_from_plan(plan, true)? else {
            return Ok(None);
        };
        match fs::symlink_metadata(handle.worktree_path.join("target")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Ok(None),
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => return Ok(None),
            Ok(_) => {}
        }
        let common = GoalWorktreeAdapter::canonical_common(&handle)?;
        let _common = match self.worktrees.common_lock(&common) {
            Ok(lock) => lock,
            Err(error) if error.code == "worktree_resource_busy" => return Ok(None),
            Err(error) => return Err(error),
        };
        if self.other_pending_operation(plan, &common) {
            return Ok(None);
        }
        let busy = peer_store::ExecutionResourceStore::open_or_initialize(&self.data_home)
            .and_then(|store| {
                store.inspect_worktree_cleanup(
                    &handle.worktree_path,
                    &handle.repository_root,
                    &common,
                )
            })
            .map_err(|_| ProjectError::code("OUTCOME_UNKNOWN"))?;
        if busy.is_some() {
            return Ok(None);
        }
        self.worktrees
            .stage_ignored_target_reclamation(&handle, plan_id)
    }
}
