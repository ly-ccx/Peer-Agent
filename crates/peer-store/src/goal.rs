//! Canonical Goal execution facts for the native CLI. UI bodies/checkpoints stay
//! in their original files; this is a fresh source projection, never live proof.
use crate::{StoreError, files, valid_id};
use peer_protocol::{
    GoalFactProjector, JsonLimits, JsonSelection as S, ProjectionError, ProjectionLimits,
    project_json_selected_reader,
};
use serde_json::Value;
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
mod approval;
mod context;
mod explorer;
mod mirror;
mod ordinary_create;
mod runner;
mod task_update;
mod tool_view;
mod verifier;

// Preserve the validation scope of each caller, but only retain selected rows.
fn index_rows(
    path: &Path,
    cancel: Option<&AtomicBool>,
    mut select: impl FnMut(&Value) -> bool,
) -> Result<Vec<Value>, GoalError> {
    let mut rows = Vec::new();
    crate::durable_jsonl::scan_records(path, cancel, |_, row| {
        if let Some(row) = row
            && select(&row)
        {
            rows.push(row);
        }
        Ok(())
    })?;
    Ok(rows)
}

fn conversation_rows(
    path: &Path,
    cancel: Option<&AtomicBool>,
    conversation: &str,
    requested: Option<&str>,
) -> Result<Vec<Value>, GoalError> {
    crate::durable_jsonl::check_cancel(cancel)?;
    if let Some(plan) = requested
        && let Some(row) = crate::store_index::goal(path, plan)
    {
        return Ok(if row["conversationId"] == conversation {
            vec![row]
        } else {
            vec![]
        });
    }
    let mut ids = std::collections::HashSet::new();
    let mut invalid = false;
    let rows = index_rows(path, cancel, |row| {
        let id = row["planId"].as_str().unwrap_or_default();
        if !valid_id(id, false) || !ids.insert(id.to_owned()) {
            invalid = true;
        }
        row["conversationId"] == conversation && requested.is_none_or(|plan| plan == id)
    })?;
    if invalid {
        return Err(GoalError::Invalid);
    }
    Ok(rows)
}

fn stage_plan(
    path: &Path,
    cancel: Option<&AtomicBool>,
    entry: &Value,
) -> Result<crate::durable_jsonl::Snapshot, GoalError> {
    let mut count = 0;
    let staged = crate::durable_jsonl::stage_edit(path, cancel, |row| {
        if row["planId"] == entry["planId"] {
            *row = entry.clone();
            count += 1;
        }
        Ok(true)
    })?;
    if count != 1 {
        return Err(GoalError::Changed);
    }
    Ok(staged)
}
pub use approval::PlanApprovalDecision;
pub use explorer::{
    AutomaticInspect, EXPLORER_TIMEOUT_MS, EXPLORER_TOOL_LIMIT, ExplorerDispatch, ExplorerLease,
    ExplorerSettlement,
};
pub use mirror::{GoalExecutionFact, GoalMirrorCommit, GoalMirrorTransaction};
pub use ordinary_create::{GoalPublication, OrdinaryGoalDraft, OrdinaryGoalKind};
pub use runner::{OrdinaryRunner, RunnerAdmission, RunnerPhase, RunnerStop};
pub use task_update::GoalTaskPublication;
pub use verifier::{VerifierLease, VerifierReceipt, VerifierSettlement};
static TASK: S<'static> = S::Object(&[("status", S::Full), ("subtasks", S::Each(&TASK))]);
const RUNNER: S<'static> = S::Object(&[
    ("enabled", S::Full),
    ("status", S::Full),
    ("intent", S::Full),
    ("phase", S::Full),
    ("currentTaskId", S::Full),
    ("runId", S::Full),
    ("updatedAt", S::Full),
    ("interruption", S::Full),
    ("turnCount", S::Full),
    ("roundCount", S::Full),
    ("toolCallCount", S::Full),
    ("explorerCount", S::Full),
    ("contextCheckpoint", S::Object(&[])),
    ("verificationContinuation", S::Full),
]);
static PLAN: S<'static> = S::Object(&[
    ("targetWorkspacePath", S::Full),
    ("originWorkspacePath", S::Full),
    (
        "deliveryBinding",
        S::Object(&[
            ("executionIsolation", S::Full),
            ("worktreePath", S::Full),
            ("targetWorkspacePath", S::Full),
        ]),
    ),
    ("planId", S::Full),
    ("conversationId", S::Full),
    ("status", S::Full),
    ("version", S::Full),
    ("createdAt", S::Full),
    ("updatedAt", S::Full),
    ("approval", S::Object(&[("decision", S::Full)])),
    ("tasks", S::Each(&TASK)),
    ("delegationOrigin", S::Full),
    ("runner", RUNNER),
]);
static PROGRESS: S<'static> = S::Object(&[
    ("planId", S::Full),
    ("status", S::Full),
    ("updatedAt", S::Full),
    ("runner", RUNNER),
]);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalError {
    Store(StoreError),
    Invalid,
    Limit,
    Changed,
    Projection(&'static str),
}
impl GoalError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Store(e) => e.code(),
            Self::Invalid => "GOAL_SOURCE_INVALID",
            Self::Limit => "GOAL_SOURCE_LIMIT",
            Self::Changed => "GOAL_SOURCE_CHANGED",
            Self::Projection(code) => code,
        }
    }
}
impl fmt::Display for GoalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for GoalError {}
impl From<StoreError> for GoalError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::HistoryLimit => Self::Limit,
            StoreError::VersionChanged => Self::Changed,
            _ => Self::Store(e),
        }
    }
}
#[derive(Debug)]
pub struct GoalSnapshot {
    pub facts: Value,
    pub source_revision: String,
    pub source_bytes: u64,
    has_delegation_origin: bool,
}
pub struct GoalSelection {
    pub snapshot: Option<GoalSnapshot>,
    pub source_revision: String,
    index_revision: String,
}
/// Identity of one canonical local Goal that met ordinary execution intake.
/// The Host separately owns capability permission and execution.
#[derive(Clone)]
pub struct LocalGoalIntake {
    plan_id: String,
    plan_revision: String,
    index_revision: String,
    workspace: PathBuf,
    plan_directory: PathBuf,
}
impl LocalGoalIntake {
    pub fn plan_id(&self) -> &str {
        &self.plan_id
    }
}
pub struct GoalStore {
    directory: PathBuf,
}

fn matches_workspace_path(candidate: Option<&str>, workspace: &Path) -> bool {
    let Some(raw) = candidate.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if Path::new(raw) == workspace {
        return true;
    }
    match (
        std::fs::canonicalize(raw).ok(),
        std::fs::canonicalize(workspace).ok(),
    ) {
        (Some(cand_canon), Some(ws_canon)) => cand_canon == ws_canon,
        (Some(cand_canon), None) => cand_canon == workspace,
        _ => false,
    }
}

pub(super) fn plan_matches_workspace(plan: &Value, workspace: &Path) -> bool {
    if plan["deliveryBinding"]["executionIsolation"] == "worktree" {
        return matches_workspace_path(plan["deliveryBinding"]["worktreePath"].as_str(), workspace);
    }
    matches_workspace_path(plan["targetWorkspacePath"].as_str(), workspace)
        || matches_workspace_path(
            plan["deliveryBinding"]["targetWorkspacePath"].as_str(),
            workspace,
        )
        || matches_workspace_path(plan["originWorkspacePath"].as_str(), workspace)
}
fn read(
    path: &Path,
    spec: &S<'_>,
    max: u64,
    cancel: Option<&AtomicBool>,
) -> Result<Option<(Value, u64)>, GoalError> {
    let Some((file, before)) = files::open(path, max)? else {
        return Ok(None);
    };
    let result = project_json_selected_reader(
        &file,
        spec,
        ProjectionLimits {
            source_bytes: max,
            selected: JsonLimits {
                bytes: 4 * 1024 * 1024,
                nodes: 32_768,
                depth: 64,
                string_bytes: 4 * 1024 * 1024,
            },
            key_bytes: 512,
        },
        cancel,
    )
    .map_err(|e| match e {
        ProjectionError::LimitExceeded => GoalError::Limit,
        ProjectionError::InvalidJson => GoalError::Invalid,
        ProjectionError::Cancelled => GoalError::Store(StoreError::Cancelled),
        ProjectionError::ReadFailed => GoalError::Store(StoreError::ReadFailed),
    })?;
    if files::identity(path)?.as_ref() != Some(&before) {
        return Err(GoalError::Changed);
    }
    Ok(Some((result.value, result.source_bytes)))
}
impl GoalStore {
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        Self {
            directory: data_home.as_ref().join("goal-plans"),
        }
    }
    /// This is the discovery snapshot. Callers still verify the selected plan body.
    pub fn index_entries(&self) -> Result<Vec<Value>, StoreError> {
        crate::durable_jsonl::read_records(&self.directory.join("index.jsonl"), None)
    }
    /// The caller already holds the goal index lock across plan publication.
    pub fn publish_index_entry(
        &self,
        entry: &Value,
        guard: &crate::DirectoryLock,
    ) -> Result<(), StoreError> {
        let path = self.directory.join("index.jsonl");
        let before = files::identity(&path)?;
        let id = entry["planId"]
            .as_str()
            .filter(|id| valid_id(id, false))
            .ok_or(StoreError::InvalidInput)?;
        guard.check_owned()?;
        if crate::store_index::entities::writable(&path)? {
            return crate::store_index::entities::single(&path, entry.clone(), &before, || {
                guard.check_owned()
            });
        }
        let mut found = false;
        let mut staged = crate::durable_jsonl::stage_edit(&path, None, |row| {
            if row["planId"] == id {
                if found {
                    return Err(StoreError::GoalCorrupt);
                }
                *row = entry.clone();
                found = true;
            }
            Ok(true)
        })?;
        if !found {
            staged.push(entry)?
        }
        guard.check_owned()?;
        staged.publish(None)
    }
    /// The existing index selects candidates; every candidate is hydrated from
    /// canonical plan + runner progress. A broken/missing index cannot establish
    /// that an ancestor does not exist and thereby expand permission ancestry.
    pub fn active_by_conversation(
        &self,
        conversation: &str,
        projector: &impl GoalFactProjector,
        cancel: Option<&AtomicBool>,
    ) -> Result<GoalSelection, GoalError> {
        self.select_by_conversation(conversation, projector, cancel, |goal| {
            goal.facts["active"] == true
        })
    }

    /// Read-only list of all goal plans associated with a conversation, sorted newest first.
    pub fn list_by_conversation(
        &self,
        conversation: &str,
        projector: &impl GoalFactProjector,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<GoalSnapshot>, GoalError> {
        if !valid_id(conversation, false) {
            return Err(GoalError::Invalid);
        }
        let path = self.directory.join("index.jsonl");
        let Some(before) = files::identity(&path)? else {
            return Ok(Vec::new());
        };
        let rows = conversation_rows(&path, cancel, conversation, None)?;

        let mut out = Vec::new();
        for row in rows {
            crate::durable_jsonl::check_cancel(cancel)?;
            let id = row["planId"]
                .as_str()
                .filter(|id| valid_id(id, false))
                .ok_or(GoalError::Invalid)?;
            let snapshot = self.read(id, projector, cancel)?;
            if snapshot.facts["conversationId"] != conversation {
                return Err(GoalError::Invalid);
            }
            out.push(snapshot);
        }
        if files::identity(&path)?.as_ref() != Some(&before) {
            return Err(GoalError::Changed);
        }
        out.sort_by(|a, b| {
            b.facts["updatedAt"]
                .as_str()
                .unwrap_or("")
                .cmp(a.facts["updatedAt"].as_str().unwrap_or(""))
        });
        Ok(out)
    }

    pub fn observe_local_intake(
        &self,
        conversation: &str,
        workspace: &Path,
        projector: &impl GoalFactProjector,
        cancel: Option<&AtomicBool>,
    ) -> Result<Option<LocalGoalIntake>, GoalError> {
        self.observe_local_goal(conversation, workspace, projector, cancel, |facts| {
            matches!(
                facts["status"].as_str(),
                Some("accepted" | "approved" | "executing")
            )
        })
    }

    pub fn observe_runner_intake(
        &self,
        conversation: &str,
        workspace: &Path,
        projector: &impl GoalFactProjector,
        created: &std::collections::HashSet<&str>,
    ) -> Result<Option<LocalGoalIntake>, GoalError> {
        self.observe_local_goal(conversation, workspace, projector, None, |facts| {
            matches!(
                facts["status"].as_str(),
                Some("accepted" | "approved" | "executing" | "completed")
            ) && facts["planId"]
                .as_str()
                .is_some_and(|id| created.contains(id))
        })
    }

    fn observe_local_goal(
        &self,
        conversation: &str,
        workspace: &Path,
        projector: &impl GoalFactProjector,
        cancel: Option<&AtomicBool>,
        eligible: impl Fn(&Value) -> bool,
    ) -> Result<Option<LocalGoalIntake>, GoalError> {
        crate::durable_jsonl::check_cancel(cancel)?;
        if files::identity(&self.directory.join("index.jsonl"))?.is_none() {
            return Ok(None);
        }
        let selection = self.select_by_conversation(conversation, projector, cancel, |goal| {
            let facts = &goal.facts;
            !goal.has_delegation_origin
                && facts["inheritanceStopped"] == false
                && eligible(facts)
                && !matches!(
                    facts["runner"]["status"].as_str(),
                    Some(
                        "paused"
                            | "waiting_user"
                            | "blocked"
                            | "budget_exhausted"
                            | "failed"
                            | "completed"
                    )
                )
                && facts["resourceDirectory"]
                    .as_str()
                    .and_then(|path| std::fs::canonicalize(path).ok())
                    .as_deref()
                    == Some(workspace)
        })?;
        let Some(goal) = selection.snapshot else {
            return Ok(None);
        };
        Ok(Some(LocalGoalIntake {
            plan_id: goal.facts["planId"]
                .as_str()
                .ok_or(GoalError::Invalid)?
                .into(),
            plan_revision: goal.source_revision,
            index_revision: selection.index_revision,
            workspace: workspace.into(),
            plan_directory: goal.facts["resourceDirectory"]
                .as_str()
                .ok_or(GoalError::Invalid)?
                .into(),
        }))
    }

    pub fn check_local_intake(&self, intake: &LocalGoalIntake) -> Result<(), GoalError> {
        let index_revision =
            files::fingerprint(&[files::identity(&self.directory.join("index.jsonl"))?]);
        if index_revision != intake.index_revision
            || self.revision(&intake.plan_id)? != intake.plan_revision
            || std::fs::canonicalize(&intake.plan_directory).as_ref().ok()
                != Some(&intake.workspace)
        {
            return Err(GoalError::Changed);
        }
        Ok(())
    }

    pub fn read_local_goal(&self, intake: &LocalGoalIntake) -> Result<Value, GoalError> {
        self.check_local_intake(intake)?;
        let plan = self.read_context(&intake.plan_id, &intake.plan_revision)?;
        self.check_local_intake(intake)?;
        Ok(plan)
    }

    fn select_by_conversation(
        &self,
        conversation: &str,
        projector: &impl GoalFactProjector,
        cancel: Option<&AtomicBool>,
        eligible: impl Fn(&GoalSnapshot) -> bool,
    ) -> Result<GoalSelection, GoalError> {
        if !valid_id(conversation, false) {
            return Err(GoalError::Invalid);
        }
        let path = self.directory.join("index.jsonl");
        let before = files::identity(&path)?.ok_or(StoreError::NotFound)?;
        let rows = conversation_rows(&path, cancel, conversation, None)?;

        let mut sources = Vec::new();
        let mut selected: Option<GoalSnapshot> = None;
        for row in rows {
            let id = row["planId"]
                .as_str()
                .filter(|id| valid_id(id, false))
                .ok_or(GoalError::Invalid)?;
            let snapshot = self.read(id, projector, cancel)?;
            if snapshot.facts["conversationId"] != conversation {
                return Err(GoalError::Invalid);
            }
            sources.push((id.to_owned(), snapshot.source_revision.clone()));
            if !eligible(&snapshot) {
                continue;
            }
            let updated = snapshot.facts["updatedAt"]
                .as_str()
                .ok_or(GoalError::Invalid)?;
            // Match the canonical index's descending ISO string ordering. Other
            // historical date encodings require an explicit compatible adapter.
            if !updated.is_ascii() || !updated.ends_with('Z') || updated.len() < 20 {
                return Err(GoalError::Projection("GOAL_TIMESTAMP_UNSUPPORTED"));
            }
            if selected
                .as_ref()
                .is_none_or(|old| updated > old.facts["updatedAt"].as_str().unwrap_or(""))
            {
                selected = Some(snapshot);
            }
        }
        if files::identity(&path)?.as_ref() != Some(&before) {
            return Err(GoalError::Changed);
        }
        // Recheck all candidate source pairs, not just the winning plan.
        for (id, revision) in &sources {
            if self.revision(id)? != *revision {
                return Err(GoalError::Changed);
            }
        }
        crate::durable_jsonl::check_cancel(cancel)?;
        let index_revision = files::fingerprint(&[Some(before)]);
        let bindings = serde_json::json!([index_revision, sources]);
        let source_revision =
            peer_protocol::javascript_json_digest(&bindings).map_err(|_| GoalError::Limit)?;
        Ok(GoalSelection {
            snapshot: selected,
            source_revision,
            index_revision,
        })
    }
    pub fn revision(&self, id: &str) -> Result<String, GoalError> {
        if !valid_id(id, false) {
            return Err(GoalError::Invalid);
        }
        Ok(files::fingerprint(&[
            files::identity(&self.directory.join(format!("{id}.json")))?,
            files::identity(
                &self
                    .directory
                    .join("runner-progress")
                    .join(format!("{id}.json")),
            )?,
        ]))
    }
    pub fn read(
        &self,
        id: &str,
        projector: &impl GoalFactProjector,
        cancel: Option<&AtomicBool>,
    ) -> Result<GoalSnapshot, GoalError> {
        self.read_bounded(id, projector, cancel, 1024 * 1024 * 1024)
    }

    fn read_bounded(
        &self,
        id: &str,
        projector: &impl GoalFactProjector,
        cancel: Option<&AtomicBool>,
        max_plan_bytes: u64,
    ) -> Result<GoalSnapshot, GoalError> {
        crate::durable_jsonl::check_cancel(cancel)?;
        if !valid_id(id, false) {
            return Err(GoalError::Invalid);
        }
        let paths = [
            self.directory.join(format!("{id}.json")),
            self.directory
                .join("runner-progress")
                .join(format!("{id}.json")),
        ];
        let before: Vec<_> = paths
            .iter()
            .map(|p| files::identity(p))
            .collect::<Result<_, _>>()?;
        let (plan, bytes) =
            read(&paths[0], &PLAN, max_plan_bytes, cancel)?.ok_or(StoreError::NotFound)?;
        if plan["planId"] != id {
            return Err(GoalError::Invalid);
        }
        let progress = read(&paths[1], &PROGRESS, 4 * 1024 * 1024, cancel)?;
        if progress
            .as_ref()
            .is_some_and(|(p, _)| p["planId"] != id || !p["runner"].is_object())
        {
            return Err(GoalError::Invalid);
        }
        let facts = projector
            .execution_facts(&plan, progress.as_ref().map(|p| &p.0))
            .map_err(GoalError::Projection)?;
        let after: Vec<_> = paths
            .iter()
            .map(|p| files::identity(p))
            .collect::<Result<_, _>>()?;
        if before != after {
            return Err(GoalError::Changed);
        }
        crate::durable_jsonl::check_cancel(cancel)?;
        Ok(GoalSnapshot {
            facts,
            source_revision: files::fingerprint(&before),
            source_bytes: bytes + progress.map_or(0, |(_, n)| n),
            has_delegation_origin: !plan["delegationOrigin"].is_null(),
        })
    }

    pub fn read_plan_snapshot(&self, plan_id: &str) -> Result<Option<Value>, GoalError> {
        if !valid_id(plan_id, false) {
            return Err(GoalError::Invalid);
        }
        let path = self.directory.join(format!("{plan_id}.json"));
        if files::identity(&path)?.is_none() {
            return Ok(None);
        }
        let revision = self.revision(plan_id)?;
        let plan = self.read_context(plan_id, &revision)?;
        if plan["planId"] != plan_id {
            return Err(GoalError::Invalid);
        }
        Ok(Some(plan))
    }

    pub fn observe_plan_for_runner(
        &self,
        plan_id: &str,
        workspace: &Path,
        projector: &impl GoalFactProjector,
    ) -> Result<LocalGoalIntake, GoalError> {
        if !valid_id(plan_id, false) {
            return Err(GoalError::Invalid);
        }
        let index_path = self.directory.join("index.jsonl");
        let index_before = files::identity(&index_path)?.ok_or(StoreError::NotFound)?;
        let snapshot = self.read(plan_id, projector, None)?;
        let raw = self.read_context(plan_id, &snapshot.source_revision)?;
        if snapshot.has_delegation_origin
            || !raw["parentPlanId"].is_null()
            || !raw["delegationOrigin"].is_null()
        {
            return Err(GoalError::Projection("goal_plan_requires_current_owner"));
        }
        let canonical_ws =
            std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
        if !plan_matches_workspace(&raw, &canonical_ws) {
            return Err(GoalError::Projection("goal_plan_requires_current_owner"));
        }
        let resource_dir = snapshot.facts["resourceDirectory"]
            .as_str()
            .ok_or(GoalError::Projection("goal_plan_requires_current_owner"))?;
        if std::fs::canonicalize(resource_dir).as_ref().ok() != Some(&canonical_ws) {
            return Err(GoalError::Projection("goal_plan_requires_current_owner"));
        }
        let index_revision = files::fingerprint(&[Some(index_before)]);
        Ok(LocalGoalIntake {
            plan_id: plan_id.to_owned(),
            plan_revision: snapshot.source_revision,
            index_revision,
            workspace: canonical_ws,
            plan_directory: resource_dir.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plan_matches_workspace_respects_worktree_and_fallback_precedence() {
        let root = tempfile::tempdir().unwrap();
        let origin = root.path().join("origin");
        let worktree = root.path().join("wt-1");
        let other = root.path().join("other");
        std::fs::create_dir_all(&origin).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::create_dir_all(&other).unwrap();

        let isolated = json!({
            "originWorkspacePath": origin,
            "targetWorkspacePath": origin,
            "deliveryBinding": {
                "executionIsolation": "worktree",
                "worktreePath": worktree,
                "targetWorkspacePath": origin,
            }
        });
        assert!(plan_matches_workspace(&isolated, &worktree));
        assert!(plan_matches_workspace(
            &isolated,
            &std::fs::canonicalize(&worktree).unwrap()
        ));
        assert!(!plan_matches_workspace(&isolated, &origin));
        assert!(!plan_matches_workspace(&isolated, &other));

        let direct = json!({
            "originWorkspacePath": origin,
            "targetWorkspacePath": other,
        });
        assert!(plan_matches_workspace(&direct, &other));
        assert!(plan_matches_workspace(&direct, &origin));
    }
}
