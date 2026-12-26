//! ADR 160/164. Local owner control only. Never route through a worker tool.
use super::*;
use crate::worktree::workbench::{self, store_error};
use peer_store::matter::{
    MatterStore, MatterStoreError,
    worktree_fences::{ProtectedCheckout as Row, Stop},
};

fn unmanaged() -> ProjectError {
    ProjectError::code("UNMANAGED_WORKTREE_FORBIDDEN")
}
// An alias is sufficient for *finding* an existing historical record.
// It must not replace the exact managed path check before deleting files.
fn same_location(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    let (Some(x), Some(y)) = (a.as_str(), b.as_str()) else {
        return false;
    };
    let (x, y) = (Path::new(x), Path::new(y));
    x.is_absolute()
        && y.is_absolute()
        && !x.is_symlink()
        && !y.is_symlink()
        && x.canonicalize()
            .is_ok_and(|p| y.canonicalize().as_ref().ok() == Some(&p))
}
fn same(a: &Row, b: &Row) -> bool {
    let (x, y) = (&a.binding, &b.binding);
    a.key.worktree_id == b.key.worktree_id
        || ["path", "directory"]
            .iter()
            .any(|k| x[*k].as_str().is_some_and(|s| !s.is_empty()) && x[*k] == y[*k])
        || (x["common"].is_string()
            && x["common"] == y["common"]
            && x["branch"].is_string()
            && x["branch"] == y["branch"])
}
fn group(rows: &[Row], r: &Row) -> Vec<Row> {
    rows.iter()
        .filter(|s| same(s, r) && s.fenced == r.fenced)
        .cloned()
        .collect()
}
fn record_cleared(row: &Row) -> bool {
    !row.fenced
        && row.proof.as_deref().is_some_and(|p| {
            p.starts_with("owner_manual_attestation:") && p.ends_with(":record_only")
        })
}
fn summary(rows: &[Row]) -> Value {
    let r = &rows[0];
    let id = r.key.worktree_id.as_deref().unwrap_or_default();
    let missing = rows.iter().any(|s| s.proof.is_none());
    json!({"worktreeId":id,"shortId":id.chars().take(8).collect::<String>(),"worktreePath":r.binding["path"],"branch":r.binding["branch"],
      "matterId":r.matter,"matterNumber":r.number,"matterTitle":r.title,"matterStatus":r.status,
      "matterIds":rows.iter().filter_map(|r|r.matter.as_ref()).collect::<std::collections::BTreeSet<_>>(),
      "fenceSessionIds":rows.iter().map(|s|&s.key.session_id).collect::<std::collections::BTreeSet<_>>(),
      "fenceCount":if r.fenced{rows.len()}else{0},"legacyMissingProof":missing,
      "fenceReasonCode":if !r.fenced{"cleanup_pending"}else if missing{"missing_exit_proof"}else{"pending_review"},
      "clearMode":"blocked","canOwnerManualClear":false,"activeRunPresent":rows.iter().any(|s|s.active),"blockedReason":null})
}
// Legacy stopping rows have no timestamp. Always observe at least the full
// stop window in this host before considering a manual abandonment.
fn stopping_now(row: &Row) -> bool {
    if !row.stopping {
        return false;
    }
    use std::{
        collections::HashMap,
        sync::{Mutex, OnceLock},
        time::{Duration, Instant},
    };
    static FIRST: OnceLock<Mutex<HashMap<(String, u64), Instant>>> = OnceLock::new();
    FIRST
        .get_or_init(Default::default)
        .lock()
        .map_or(true, |mut seen| {
            seen.retain(|_, at| at.elapsed() < Duration::from_secs(3600));
            seen.entry((row.key.attempt_id.clone(), row.version))
                .or_insert_with(Instant::now)
                .elapsed()
                < Duration::from_millis(1200)
        })
}

fn recorded_live(handle: &Value) -> bool {
    use peer_runtime::recorder::{Recorder, RecorderProof, prove};
    let Some(child) = handle.get("child") else {
        return false;
    };
    let Ok(record) = serde_json::from_value::<Recorder>(child.clone()) else {
        return false;
    };
    if !record.complete() {
        return false;
    }
    // Project I/O runs on a blocking lane, sometimes inside a Tokio host.
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_or(true, |rt| {
                rt.block_on(prove(&record)) == RecorderProof::Alive
            })
    })
    .join()
    .unwrap_or(true)
}

type Pending = std::collections::HashMap<std::path::PathBuf, std::collections::HashSet<String>>;

impl SessionSupervisor {
    fn pending_by_repo(&self) -> Result<Pending, ProjectError> {
        #[derive(serde::Deserialize)]
        struct Header {
            #[serde(rename = "worktreeOperation", default)]
            operation: Value,
        }
        let mut pending = Pending::new();
        let mut add = |id: String, op: &Value| {
            if let Some(common) = op["repoCommonDir"].as_str() {
                pending.entry(common.into()).or_default().insert(id);
            }
        };
        for row in self
            .classic_summaries()
            .into_iter()
            .filter(|s| s.matter_id.is_none())
        {
            if let Ok(bytes) = std::fs::read(self.plan_file(&row.plan_id))
                && let Ok(header) = serde_json::from_slice::<Header>(&bytes)
            {
                add(row.plan_id, &header.operation);
            }
        }
        // Only current operations need the generation/binding checks in project_lifecycle.
        for id in crate::supervisor::checkpoint::worker_store(&self.data_home)
            .pending_worktree_plans()
            .map_err(store_error)?
        {
            if let Ok(plan) = self.read_plan(&id) {
                add(id, &plan["worktreeOperation"])
            }
        }
        Ok(pending)
    }

    fn protected_rows(&self, ws: &str) -> Result<Vec<Row>, ProjectError> {
        let mut rows = MatterStore::new(&self.data_home)
            .query(ws, peer_store::matter::MatterQuery::protected_checkouts())
            .map(Option::unwrap_or_default)
            .map_err(store_error)?;
        // A read never repairs an index. Recover from the exact session and
        // its existing Plan only, never from a client path or a directory scan.
        for row in rows.iter_mut().filter(|r| r.missing_index) {
            let Some(plan) = (!row.plan.is_empty())
                .then(|| self.read_plan(&row.plan).ok())
                .flatten()
                .or_else(|| self.find_plan_by_session(ws, &row.key.session_id))
            else {
                continue;
            };
            let origin = &plan["delegationOrigin"];
            if origin["workspaceId"] != ws
                || origin["sessionId"] != row.key.session_id
                || origin["executionGeneration"] != row.key.generation
                || origin["followUpEpoch"].as_u64().unwrap_or_default() != row.key.follow_up_epoch
                || (row.binding["path"].is_string()
                    && !same_location(
                        &row.binding["path"],
                        &plan["deliveryBinding"]["worktreePath"],
                    ))
            {
                continue;
            }
            let Some(key) = workbench::binding_key(&plan) else {
                continue;
            };
            row.plan = plan["planId"].as_str().ok_or_else(unmanaged)?.into();
            row.binding = serde_json::from_str(&key).map_err(|_| unmanaged())?;
            row.key
                .worktree_id
                .get_or_insert_with(|| format!("legacy-{}", row.key.attempt_id));
        }
        Ok(rows)
    }
    pub fn fenced_cleanup_candidates(&self, ws: &str) -> Result<Value, ProjectError> {
        let rows = self.protected_rows(ws)?;
        let mut candidates = vec![];
        let mut pending = None;
        for (i, r) in rows.iter().enumerate() {
            if record_cleared(r)
                || r.key.worktree_id.is_none()
                || rows[..i].iter().any(|s| !record_cleared(s) && same(s, r))
            {
                continue;
            }
            let batch = group(&rows, r);
            let mut card = summary(&batch);
            if pending.is_none() {
                pending = Some(self.pending_by_repo()?);
            }
            match self.owner_activity(ws, &batch, &mut card, pending.as_ref()) {
                Err(e) => card["blockedReason"] = json!(e.code),
                Ok(()) if card["blockedReason"].is_string() => (),
                Ok(()) => match self.owner_target(ws, &batch, &mut card) {
                    Ok((plan, _))
                        if !r.fenced && plan["worktreeCleanup"]["status"] == "cleaned" =>
                    {
                        continue;
                    }
                    Ok(_) => card["clearMode"] = json!("remove_directory"),
                    Err(e) if r.fenced && card["portScanUnavailable"] == false => {
                        card["clearMode"] = json!("clear_record_only");
                        card["directoryBlockedReason"] = json!(e.code);
                    }
                    Err(e) => card["blockedReason"] = json!(e.code),
                },
            }
            card["canOwnerManualClear"] = json!(card["clearMode"] != "blocked");
            if card["clearMode"] == "clear_record_only" {
                card["gitStateUnknown"] = json!(true);
            }
            candidates.push(card);
        }
        Ok(json!({"ok":true,"candidates":candidates}))
    }

    fn owner_target(
        &self,
        ws: &str,
        rows: &[Row],
        card: &mut Value,
    ) -> Result<(Value, WorktreeHandle), ProjectError> {
        let r = &rows[0];
        let mut plan = self
            .read_plan(&r.plan)
            .map_err(|_| ProjectError::code("PLAN_UNAVAILABLE"))?;
        let b = &plan["deliveryBinding"];
        if b["worktreePath"] == b["targetWorkspacePath"]
            || b["worktreePath"] == plan["originWorkspacePath"]
        {
            return Err(ProjectError::code("PRIMARY_WORKTREE_FORBIDDEN"));
        }
        if b["worktreePath"] != r.binding["path"]
            && same_location(&b["worktreePath"], &r.binding["path"])
        {
            return Err(ProjectError::code("WORKTREE_PATH_ALIAS"));
        }
        if plan["delegationOrigin"]["workspaceId"] != ws
            || plan["planId"] != r.plan
            || b["worktreePath"] != r.binding["path"]
            || b["branch"] != r.binding["branch"]
            || b["repoCommonDir"] != r.binding["common"]
            || b["baselineCommit"] != r.binding["base"]
            || plan["createdAt"] != r.binding["created"]
            || b["executionRoot"] != b["worktreePath"]
            || b["taskBranch"] != b["branch"]
        {
            return Err(unmanaged());
        }
        let h = self
            .worktree_handle_from_plan(&plan, false)?
            .ok_or_else(unmanaged)?;
        if h.worktree_path.is_symlink() {
            return Err(ProjectError::code("WORKTREE_SYMLINK"));
        }
        self.worktrees.check_matter_cleanup_path(&h, &r.plan)?;
        let path = &h.worktree_path;
        let exists = path.try_exists().map_err(|_| unmanaged())?;
        card["directoryExists"] = json!(exists);
        self.load_worktree_state(&mut plan)?;
        if !r.fenced && plan["worktreeCleanup"]["status"] == "cleaned" {
            return Ok((plan, h));
        }
        let common = GoalWorktreeAdapter::canonical_common(&h)?;
        if json!(common) != r.binding["common"]
            || rows.iter().any(|s| {
                s.binding["path"] != r.binding["path"]
                    || s.binding["branch"] != r.binding["branch"]
                    || s.binding["common"] != r.binding["common"]
            })
        {
            return Err(unmanaged());
        }
        if exists
            && rows.iter().any(|s| {
                !s.binding["directory"].is_null()
                    && json!(peer_store::matter::matter_directory_identity(path))
                        != s.binding["directory"]
            })
        {
            return Err(ProjectError::code("WORKTREE_IDENTITY_CHANGED"));
        }
        let counts = if exists {
            self.worktrees.check_owner_residue(&h, &r.plan)?;
            workbench::git_snapshot(&self.worktrees, &plan, &h)
                .and_then(|_| workbench::owner_counts(&h, true))
        } else {
            Ok((0, 0))
        };
        if exists && rows.iter().any(|s| s.missing_index) && counts.is_err() {
            return Err(ProjectError::code("WORKTREE_OWNERSHIP_MISSING"));
        }
        card["gitStateUnknown"] =
            json!(counts.is_err() || exists && r.binding["directory"].is_null());
        let (dirty, ahead) = counts.unwrap_or_default();
        card["dirty"] = json!(dirty > 0);
        card["uncommittedCount"] = json!(dirty);
        card["aheadCount"] = json!(ahead);
        Ok((plan, h))
    }

    fn has_live_host_execution_key(
        &self,
        key: &peer_store::matter::worktree_fences::WorkerKey,
    ) -> bool {
        self.has_live_episode_key(key)
            || self
                .verifying_sessions
                .lock()
                .map_or(true, |active| active.contains_key(&key.session_id))
    }

    // Probe execution independently of delete eligibility. A changed directory
    // can never short-circuit the checks on the original session/lease.
    fn owner_activity(
        &self,
        ws: &str,
        rows: &[Row],
        card: &mut Value,
        index: Option<&Pending>,
    ) -> Result<(), ProjectError> {
        let other_pending = |plan: &Value, common: &Path| match index {
            None => self.other_pending_operation(plan, common),
            Some(map) => map
                .get(common)
                .is_some_and(|ids| ids.iter().any(|id| plan["planId"] != *id)),
        };
        let mut active = false;
        let mut pids = std::collections::BTreeSet::new();
        let mut paths = std::collections::BTreeSet::new();
        let store = peer_store::ExecutionResourceStore::open_or_initialize(&self.data_home)
            .map_err(|_| ProjectError::code("RESOURCE_CHECK_FAILED"))?;
        for row in rows {
            match self.read_plan(&row.plan) {
                Ok(mut plan) => {
                    if plan["delegationOrigin"]["workspaceId"] != ws || plan["planId"] != row.plan {
                        return Err(ProjectError::code("PLAN_SCOPE_MISMATCH"));
                    }
                    self.load_worktree_state(&mut plan)
                        .map_err(|_| ProjectError::code("OPERATION_CHECK_FAILED"))?;
                    let binding = &plan["deliveryBinding"];
                    let repo = Path::new(
                        binding["targetWorkspacePath"]
                            .as_str()
                            .ok_or_else(unmanaged)?,
                    );
                    let common =
                        Path::new(binding["repoCommonDir"].as_str().ok_or_else(unmanaged)?);
                    active |= other_pending(&plan, common) || !plan["worktreeOperation"].is_null();
                    for source in [&binding["worktreePath"], &row.binding["path"]] {
                        let path = Path::new(source.as_str().ok_or_else(unmanaged)?);
                        if !path.is_absolute() {
                            return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
                        }
                        if path == repo || source == &plan["originWorkspacePath"] {
                            return Err(ProjectError::code("PRIMARY_WORKTREE_FORBIDDEN"));
                        }
                        let observed = path.canonicalize().unwrap_or_else(|_| path.to_owned());
                        if paths.insert(observed.clone()) {
                            active |= store
                                .inspect_owner_cleanup(&observed, repo, common)
                                .map_err(|_| ProjectError::code("RESOURCE_CHECK_FAILED"))?
                                .is_some();
                        }
                    }
                    let mut episode = plan.clone();
                    episode["delegationOrigin"]["sessionId"] = json!(row.key.session_id);
                    episode["delegationOrigin"]["executionGeneration"] = json!(row.key.generation);
                    active |=
                        row.active || stopping_now(row) || self.has_live_host_execution(&episode);
                    if let Some(group) = self.process_group(&episode).and_then(|g| g.members()) {
                        pids.extend(group.into_iter().map(|(pid, _)| pid));
                    }
                    for key in ["workerConversationId", "verifierConversationId"] {
                        if let Some(id) = plan["delegationOrigin"][key].as_str()
                            && let Some(run) = self
                                .conversations
                                .read_conversation_execution(id)
                                .map_err(|_| ProjectError::code("PROCESS_CHECK_FAILED"))?
                        {
                            for handle in run.handles {
                                if let Some(pid) = handle["child"]["pid"]
                                    .as_u64()
                                    .and_then(|v| u32::try_from(v).ok())
                                    && recorded_live(&handle)
                                {
                                    pids.insert(pid);
                                }
                            }
                        }
                    }
                }
                Err(_) => {
                    // Missing historical Plan files still fail `owner_target` with
                    // PLAN_UNAVAILABLE (blocking directory removal), but activity
                    // probes can still validate whether `clear_record_only` is safe.
                    if row.binding["scope"]
                        .as_str()
                        .is_some_and(|scope| !scope.is_empty() && scope != ws)
                    {
                        return Err(ProjectError::code("PLAN_SCOPE_MISMATCH"));
                    }
                    let common = row.binding["common"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(Path::new)
                        .ok_or_else(|| ProjectError::code("PLAN_UNAVAILABLE"))?;
                    if !common.is_absolute() {
                        return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
                    }
                    let repo = if common.file_name().is_some_and(|name| name == ".git") {
                        common.parent().unwrap_or(common)
                    } else {
                        common
                    };
                    let path = row.binding["path"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(Path::new)
                        .ok_or_else(|| ProjectError::code("PLAN_UNAVAILABLE"))?;
                    if !path.is_absolute() {
                        return Err(ProjectError::code("UNSAFE_WORKTREE_PATH"));
                    }
                    if path == repo
                        || same_location(&row.binding["path"], &json!(repo.to_string_lossy()))
                    {
                        return Err(ProjectError::code("PRIMARY_WORKTREE_FORBIDDEN"));
                    }
                    active |= other_pending(&json!({"planId": row.plan}), common);
                    let observed = path.canonicalize().unwrap_or_else(|_| path.to_owned());
                    if paths.insert(observed.clone()) {
                        active |= store
                            .inspect_owner_cleanup(&observed, repo, common)
                            .map_err(|_| ProjectError::code("RESOURCE_CHECK_FAILED"))?
                            .is_some();
                    }
                    active |= row.active
                        || stopping_now(row)
                        || self.has_live_host_execution_key(&row.key);
                    if let Some(group) = self.process_group_key(&row.key).and_then(|g| g.members())
                    {
                        pids.extend(group.into_iter().map(|(pid, _)| pid));
                    }
                }
            }
        }
        let mut live = !pids.is_empty();
        let mut ports = std::collections::BTreeSet::new();
        card["portScanUnavailable"] = json!(false);
        for path in paths {
            match workbench::ports::checkout(&path, pids.clone()) {
                Ok((found, list)) => {
                    live |= found;
                    ports.extend(list);
                }
                Err(_) => card["portScanUnavailable"] = json!(true),
            }
        }
        card["activeRunPresent"] = json!(active);
        card["liveProcessDetected"] = json!(live);
        card["listeningPorts"] = json!(ports);
        card["blockedReason"] = if !ports.is_empty() {
            json!("LIVE_PORT_PROCESS_DETECTED")
        } else if live {
            json!("LIVE_PROCESS_DETECTED")
        } else if active {
            json!("ACTIVE_RUN_PRESENT")
        } else {
            Value::Null
        };
        Ok(())
    }

    pub fn owner_clear_fence(
        &self,
        ws: &str,
        id: &str,
        confirmed: bool,
        allow_dirty: bool,
        remove: bool,
    ) -> Result<Value, ProjectError> {
        if !confirmed {
            return Err(ProjectError::code("OWNER_CONFIRMATION_REQUIRED"));
        }
        if id == "primary" || id == ws {
            return Err(ProjectError::code("PRIMARY_WORKTREE_FORBIDDEN"));
        }
        let _transition = self.transition_lock()?;
        let rows = self.protected_rows(ws)?;
        let selected = rows
            .iter()
            .find(|r| r.key.worktree_id.as_deref() == Some(id))
            .ok_or_else(unmanaged)?;
        if record_cleared(selected) {
            if remove {
                return Err(ProjectError::code("RECORD_ALREADY_CLEARED"));
            }
            return Ok(
                json!({"ok":true,"recordCleared":true,"auditRef":selected.proof,"clearedFenceCount":0,"alreadyCleared":true,"directoryRemoved":false,"branchRemoved":false}),
            );
        }
        let batch = group(&rows, selected);
        let r = &batch[0];
        let common = PathBuf::from(r.binding["common"].as_str().ok_or_else(unmanaged)?);
        let common = common.canonicalize().unwrap_or(common);
        let _guard = self.worktrees.common_lock(&common)?;
        let mut facts = summary(&batch);
        self.owner_activity(ws, &batch, &mut facts, None)?;
        if facts["blockedReason"].is_string() || (!remove && facts["portScanUnavailable"] == true) {
            if facts["blockedReason"].is_null() {
                facts["blockedReason"] = json!("PORT_SCAN_UNAVAILABLE");
            }
            return Ok(
                json!({"ok":false,"code":facts["blockedReason"],"listeningPorts":facts["listeningPorts"],"candidate":facts}),
            );
        }
        let deletion = if remove {
            let (plan, h) = self.owner_target(ws, &batch, &mut facts)?;
            if !r.fenced && plan["worktreeCleanup"]["status"] == "cleaned" {
                return Ok(
                    json!({"ok":true,"alreadyCleared":true,"auditRef":r.proof,"clearedFenceCount":0,"directoryRemoved":!h.worktree_path.exists(),"branchRemoved":plan["worktreeCleanup"]["branchDeleted"]==true,"warning":null,"error":null}),
                );
            }
            if !allow_dirty
                && (facts["gitStateUnknown"] == true
                    || facts["dirty"] == true
                    || facts["aheadCount"] != 0)
            {
                facts["clearMode"] = json!("remove_directory");
                facts["canOwnerManualClear"] = json!(true);
                return Ok(
                    json!({"ok":false,"code":"WORKTREE_DIRTY_CONFIRMATION_REQUIRED","candidate":facts,"listeningPorts":facts["listeningPorts"],"uncommittedCount":facts["uncommittedCount"],"aheadCount":facts["aheadCount"]}),
                );
            }
            let residue = facts["gitStateUnknown"] == true;
            let intent = if residue {
                let identity = peer_store::matter::matter_directory_identity(&h.worktree_path);
                self.worktrees.owner_residue_intent(
                    &h,
                    &r.plan,
                    r.binding["directory"].as_str().or(identity.as_deref()),
                )?
            } else {
                self.worktrees.plan_matter_cleanup(
                    &h,
                    &r.plan,
                    Some(allow_dirty),
                    None,
                    None,
                    None,
                )?
            };
            self.check_force_cleanup_target(&h)?;
            Some((plan, h, intent, residue))
        } else {
            if !r.fenced {
                return Err(ProjectError::code("REMOVAL_PENDING"));
            }
            None
        };
        let audit = if r.fenced {
            format!(
                "owner_manual_attestation:{}:{}",
                uuid::Uuid::new_v4(),
                if remove {
                    "no_live_process"
                } else {
                    "record_only"
                }
            )
        } else {
            r.proof.clone().ok_or_else(unmanaged)?
        };
        if r.fenced {
            MatterStore::new(&self.data_home)
                .write(ws, |tx| {
                    let mut expected = batch.clone();
                    for row in &mut expected {
                        if row.missing_index {
                            tx.restore_owner_index(row)?;
                            row.missing_index = false;
                        }
                    }
                    if group(&tx.protected_checkouts()?, r) != expected {
                        return Err(MatterStoreError::OperationConflict);
                    }
                    for row in &batch {
                        let version = if row.stopping {
                            tx.transition_worker(
                                &row.key,
                                row.version,
                                Stop::Abandon("outcome_unknown"),
                            )?
                            .version
                        } else {
                            row.version
                        };
                        tx.transition_worker(&row.key, version, Stop::Reconciled(&audit))?;
                    }
                    for row in &batch {
                        if let Some(id) = &row.matter {
                            tx.settle_owner_cancellation(id, &row.key, &audit)?;
                        }
                    }
                    if tx.binding_fenced(&r.binding.to_string())? {
                        return Err(MatterStoreError::SessionOwned);
                    }
                    Ok(())
                })
                .map_err(store_error)?;
        }
        let mut receipt = json!({"ok":true,"auditRef":audit,"clearedFenceCount":facts["fenceCount"],"alreadyCleared":!r.fenced,"directoryRemoved":false,"branchRemoved":false,"warning":null,"error":null});
        receipt["recordCleared"] = json!(!remove);
        if let Some((mut plan, h, intent, residue)) = deletion {
            let result = (|| -> Result<(), ProjectError> {
                if MatterStore::new(&self.data_home)
                    .query(
                        ws,
                        peer_store::matter::MatterQuery::binding_fenced(&r.binding.to_string()),
                    )
                    .and_then(|v| v.ok_or(MatterStoreError::Unavailable))
                    .map_err(store_error)?
                {
                    return Err(ProjectError::code("WORKTREE_FENCED"));
                }
                let changed_files = if residue {
                    vec![]
                } else {
                    self.worktrees.changed_files(&h)
                };
                self.begin_worktree_operation(
                    &mut plan,
                    common.clone(),
                    WorktreeAction::Cleanup {
                        cleanup: intent,
                        changed_files,
                    },
                )?;
                let claim = if h.worktree_path.is_dir() {
                    &h.worktree_path
                } else {
                    &common
                };
                if !self.reserve_worktree_operation(&plan, &[claim])? {
                    self.finish_worktree_operation(
                        &mut plan,
                        &json!({"status":"stopped","reason":"worktree_resource_busy"}),
                    )?;
                    return Err(ProjectError::code("worktree_resource_busy"));
                }
                // Owner authorization is bound to this operation only. No reopening worker admission.
                plan["worktreeOperation"]["dispatchAllowed"] = json!(true);
                plan["worktreeOperation"]["ownerAuditRef"] = json!(audit);
                plan["worktreeOperation"]["ownerResidue"] = json!(residue);
                self.persist_worktree_state(&mut plan, None)?;
                self.reconcile_cleanup(&mut plan, &h)?;
                Ok(())
            })();
            if let Err(e) = result {
                receipt["ok"] = json!(false);
                receipt["error"] = json!(e.code);
                receipt["code"] = json!(e.code);
            } else {
                receipt["directoryRemoved"] = json!(true);
                receipt["branchRemoved"] = json!(plan["worktreeCleanup"]["branchDeleted"] == true);
                receipt["warning"] = plan["worktreeCleanup"]["branchReason"].clone();
            }
        }
        Ok(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_index_includes_sibling_workspace_and_drops_resolved_operations() {
        use crate::supervisor::isolation_tests::{Fixture, init};
        let fixture = Fixture::new();
        init(fixture.workspace.path());
        let (summary, mut plan) = fixture.spawn("worktree", None, None);
        let host = fixture.host.supervisor();
        let common =
            std::path::PathBuf::from(plan["deliveryBinding"]["repoCommonDir"].as_str().unwrap());
        let other = tempfile::tempdir().unwrap();
        let (entry, _) = fixture.host.bind_workspace(other.path(), None).unwrap();
        plan["delegationOrigin"]["workspaceId"] = json!(entry.workspace_id);
        plan["worktreeOperation"] = json!({"repoCommonDir":common});
        host.write_plan(&plan).unwrap();
        let index = host.pending_by_repo().unwrap();
        assert!(index[&common].contains(&summary.plan_id));
        assert!(host.other_pending_operation(&json!({"planId":"unrelated"}), &common));
        plan["worktreeOperation"] = Value::Null;
        host.write_plan(&plan).unwrap();
        assert!(!host.pending_by_repo().unwrap().contains_key(&common));
    }

    #[test]
    fn r20_live_episode_blocks_manual_clear() {
        use crate::supervisor::isolation_tests::{Fixture, init};
        let fixture = Fixture::new();
        init(fixture.workspace.path());
        let (_, plan) = fixture.spawn("worktree", None, None);
        let host = fixture.host.supervisor();
        let registration = host
            .register_episode(&plan, &CancellationToken::new())
            .unwrap();
        let key: peer_store::matter::worktree_fences::WorkerKey =
            serde_json::from_value(host.worker_view(&plan).unwrap()).unwrap();
        MatterStore::new(&host.data_home)
            .write(&fixture.scope, |tx| {
                tx.transition_worker(&key, 1, Stop::Abandon("outcome_unknown"))
            })
            .unwrap();
        let result = host
            .owner_clear_fence(
                &fixture.scope,
                key.worktree_id.as_deref().unwrap(),
                true,
                true,
                true,
            )
            .unwrap();
        assert_eq!(result["code"], "ACTIVE_RUN_PRESENT", "{result}");
        let record = host
            .owner_clear_fence(
                &fixture.scope,
                key.worktree_id.as_deref().unwrap(),
                true,
                false,
                false,
            )
            .unwrap();
        assert_eq!(record["code"], "ACTIVE_RUN_PRESENT", "{record}");
        assert_eq!(host.worker_view(&plan).unwrap()["fenced"], true);
        drop(registration);
    }
    #[test]
    fn r22_missing_plan_live_episode_still_blocks_manual_clear() {
        use crate::supervisor::isolation_tests::{Fixture, init};
        let fixture = Fixture::new();
        init(fixture.workspace.path());
        let (_, plan) = fixture.spawn("worktree", None, None);
        let plan_id = plan["planId"].as_str().unwrap().to_owned();
        let host = fixture.host.supervisor();
        let registration = host
            .register_episode(&plan, &CancellationToken::new())
            .unwrap();
        let key: peer_store::matter::worktree_fences::WorkerKey =
            serde_json::from_value(host.worker_view(&plan).unwrap()).unwrap();
        let id = key.worktree_id.as_deref().unwrap();
        MatterStore::new(&host.data_home)
            .write(&fixture.scope, |tx| {
                tx.transition_worker(&key, 1, Stop::Abandon("outcome_unknown"))
            })
            .unwrap();
        let plan_file = host
            .data_home
            .join("goal-plans")
            .join(format!("{plan_id}.json"));
        std::fs::remove_file(&plan_file).unwrap();
        let list = host.fenced_cleanup_candidates(&fixture.scope).unwrap();
        let card = &list["candidates"][0];
        assert_eq!(card["clearMode"], "blocked", "{card}");
        assert_eq!(card["canOwnerManualClear"], false, "{card}");
        assert_eq!(card["blockedReason"], "ACTIVE_RUN_PRESENT", "{card}");
        let record = host
            .owner_clear_fence(&fixture.scope, id, true, false, false)
            .unwrap();
        assert_eq!(record["code"], "ACTIVE_RUN_PRESENT", "{record}");
        drop(registration);
    }
    #[tokio::test]
    async fn r20_live_process_requires_the_complete_start_identity() {
        let mut r = peer_runtime::recorder::local_recorder("test-host", "2026-12-22T00:00:00Z")
            .await
            .unwrap();
        assert!(recorded_live(&json!({"child":r})));
        r.boot_id = "different-boot".into();
        assert!(!recorded_live(&json!({"child":r})));
        assert!(!recorded_live(&json!({"child":{"pid":std::process::id()}})));
    }
}
