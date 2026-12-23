//! Core adapter for the capabilities offered to a scoped external turn.
use crate::{
    ProjectError,
    matter::{DetailPage, ListPage, LiveDispatch, MatterService, summarize_run},
    memory,
};
use peer_protocol::{ExecutionResourceScope, memory::MemoryScopeKey};
use peer_runtime::{
    CancellationToken,
    capability::{CapabilityError, ProviderPermission},
    control_mcp::{ControlCall, MAX_CONTROL_RESULT_BYTES},
    harness::HarnessRole,
    providers::{
        CapabilityProvider, EffectAdmission, EffectFuture, EffectOutcome, PreparedEffect,
        ProviderCall, ProviderRegistry, RuntimeMode,
    },
};
use peer_store::memory_governance::{CandidateChannel, CandidateRecord, CandidateState};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const WORKSPACE: &str = "local.peer_control.workspace_read";
const READ: &str = "local.peer_control.memory_read";
const PROPOSE: &str = "local.peer_control.memory_propose";
const PROGRESS: &str = "local.peer_control.matter_progress";
const MATTER_LIST: &str = "local.peer_control.matter_list";
const MATTER_READ: &str = "local.peer_control.matter_read";
const MATTER_DISPATCH: &str = "local.peer_control.matter_dispatch";
const MATTER_POST: &str = "local.peer_control.matter_post";
const MATTER_SUBMIT: &str = "local.peer_control.matter_submit";
const MATTER_CANCEL: &str = "local.peer_control.matter_cancel";
const MATTER_RESOLVE: &str = "local.peer_control.matter_resolve";
const MATTER_HANDOFF_RUN: &str = "local.peer_control.matter_handoff_run";
const GLOBAL_LIST: &str = "local.peer_control.global_bots_list";
const GLOBAL_INSPECT: &str = "local.peer_control.global_bot_inspect";
const GLOBAL_CREATE: &str = "local.peer_control.global_bot_create";
const MAIL: &str = "local.peer_control.inter_bot_mail";
const ROUTINE: &str = "local.peer_control.routine_manage";

/// Lease, review, and host ports the global main Bot already uses. External
/// engines borrow them; they do not grow a second permission path.
#[derive(Clone)]
pub(crate) struct GlobalSteward {
    pub supervisor: Arc<crate::SessionSupervisor>,
    pub activities: Arc<Mutex<super::Activities>>,
    pub statuses: Arc<Mutex<std::collections::HashMap<String, String>>>,
    pub coordination: Arc<crate::CoordinationHub>,
    pub epoch: String,
    pub review_available: bool,
    pub routine_hooks: crate::routines::RoutineToolHooks,
    pub main_conversation_id: String,
}

/// Live supervisor and lease ports for a direct lead Bot's Matter control.
/// Workers leave this empty, so lead Matter mutation/dispatch tools stay closed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeadControl {
    Denied,
    Project,
    UserRequest,
}

impl LeadControl {
    pub(super) fn for_turn(opts: &super::RunTurnOptions<'_>, remote: bool) -> Self {
        if remote {
            return Self::Denied;
        }
        if opts.kind == "user"
            && !opts
                .user_inputs
                .iter()
                .any(|i| crate::matter::tools::explicitly_without_matter(&i.text))
        {
            Self::UserRequest
        } else {
            Self::Project
        }
    }
}

#[derive(Default, Debug, Clone)]
pub(crate) struct ExternalMatterEffects {
    pub spawned_session_ids: Vec<String>,
    pub messaged_session_ids: Vec<String>,
    pub matter_changes: Vec<Value>,
}

impl ExternalMatterEffects {
    fn record_change(&mut self, receipt: &Value) {
        if receipt["matterId"].is_string() && receipt["revision"].is_u64() {
            self.matter_changes.push(receipt.clone());
        }
    }

    fn record_spawned(&mut self, receipt: &Value) {
        if let Some(run) = receipt["runId"].as_str() {
            self.spawned_session_ids.push(run.to_owned());
        }
        self.record_change(receipt);
    }

    fn record_messaged(&mut self, receipt: &Value, session: Option<String>) {
        if let Some(session) = session {
            self.messaged_session_ids.push(session);
        }
        self.record_change(receipt);
    }

    pub(crate) fn take(slot: &Mutex<Self>) -> Self {
        slot.lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }
}

#[derive(Clone)]
pub(crate) struct MatterControlHost {
    pub supervisor: Arc<crate::SessionSupervisor>,
    pub coordination: Arc<crate::CoordinationHub>,
    pub epoch: String,
    pub holds_lease: bool,
    pub anchors: Vec<String>,
    pub bus_parent: Option<String>,
    pub control: LeadControl,
    pub effects: Arc<Mutex<ExternalMatterEffects>>,
}

#[derive(Clone)]
pub(crate) struct ExternalControlProvider {
    pub logical: Option<super::logical::LogicalTurn>,
    pub workspace_id: String,
    pub conversation_id: String,
    pub root: PathBuf,
    pub role: HarnessRole,
    pub matter_id: Option<String>,
    pub run_id: String,
    pub spec_binding: Option<(u64, String)>,
    pub delivery_authority: std::sync::Arc<std::sync::OnceLock<(u64, i64)>>,
    pub is_global: bool,
    pub steward: Option<GlobalSteward>,
    pub matter_host: Option<MatterControlHost>,
    pub task_commit: Option<crate::worktree::TaskCommitProvider>,
}

impl CapabilityProvider for ExternalControlProvider {
    fn manifests(&self) -> Vec<(String, Value)> {
        let base = [
            ("peer_control_workspace_read", WORKSPACE),
            ("peer_control_memory_read", READ),
            ("peer_control_memory_propose", PROPOSE),
            ("peer_control_matter_progress", PROGRESS),
            ("peer_control_matter_list", MATTER_LIST),
            ("peer_control_matter_read", MATTER_READ),
            ("peer_control_matter_dispatch", MATTER_DISPATCH),
            ("peer_control_matter_post", MATTER_POST),
            ("peer_control_matter_submit", MATTER_SUBMIT),
            ("peer_control_matter_cancel", MATTER_CANCEL),
            ("peer_control_matter_resolve", MATTER_RESOLVE),
            ("peer_control_matter_handoff_run", MATTER_HANDOFF_RUN),
            ("peer_control_global_bots_list", GLOBAL_LIST),
            ("peer_control_global_bot_inspect", GLOBAL_INSPECT),
            ("peer_control_global_bot_create", GLOBAL_CREATE),
            ("peer_control_inter_bot_mail", MAIL),
            ("peer_control_routine_manage", ROUTINE),
        ].into_iter().map(|(name, id)| (name.into(), json!({
            "capabilityId":id,"displayName":name,"description":"Peer control for the active external attempt.",
            "sideEffectLevel":if matches!(id, WORKSPACE | READ | MATTER_LIST | MATTER_READ | GLOBAL_LIST | GLOBAL_INSPECT) {"L1"} else {"L2"},
            "modeScopes":["project_agent"],"inputSchema":{"type":"object"},
        }))).chain(crate::orchestration::services::manifests());
        match &self.task_commit {
            Some(commit) => base.chain(commit.manifests()).collect(),
            None => base.collect(),
        }
    }

    fn prepare(
        &mut self,
        capability: &str,
        mut args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, CapabilityError> {
        if self.root != workspace {
            return Err(CapabilityError("runtime_scope_mismatch"));
        }
        if let Some(tool) = crate::orchestration::services::tool_for(capability) {
            if tool.is_lead_only() && matches!(self.role, HarnessRole::Worker) {
                return Err(CapabilityError("FORBIDDEN"));
            }
            let host = self.require_lead_matter_host()?;
            if host.control == LeadControl::Denied {
                return Err(CapabilityError("PERMISSION_DENIED"));
            }
            if !host.holds_lease
                || !host
                    .coordination
                    .holds_generation(&self.workspace_id, &host.epoch)
            {
                return Err(CapabilityError("LEASE_REQUIRED"));
            }
            let state = self.execution_state(host.bus_parent.clone());
            {
                let mut state = state
                    .lock()
                    .map_err(|_| CapabilityError("TURN_UNAVAILABLE"))?;
                if tool.is_group() {
                    state.logical = self.logical.clone();
                }
                if tool.is_roster() {
                    state.logical = self.logical.clone();
                    state.kind = "user".into();
                }
                state.holds_lease = host.holds_lease;
                state.current_input_anchors = host.anchors.clone();
                state.current_input_id = host.anchors.first().cloned().unwrap_or_default();
                state.matter.source = host.anchors.first().cloned();
                state.matter.can_create = host.control == LeadControl::UserRequest
                    && !self.is_global
                    && self.matter_id.is_none()
                    && state.matter.source.is_some();
                state.matter.origin_chat_id = Some(self.conversation_id.clone());
            }
            return crate::provider::ProjectCapabilityProvider::with_coordination(
                home,
                Arc::clone(&host.supervisor),
                Arc::clone(&host.coordination),
                state,
            )
            .prepare(capability, args, workspace, home);
        }
        if capability == peer_store::vault_rules::TASK_COMMIT_CAPABILITY {
            if matches!(self.role, HarnessRole::Direct) || self.matter_id.is_none() {
                return Err(CapabilityError("runtime_scope_mismatch"));
            }
            let Some(mut commit) = self.task_commit.clone() else {
                return Err(CapabilityError("worktree_identity_mismatch"));
            };
            return commit.prepare(capability, args, workspace, home);
        }
        if capability == WORKSPACE {
            let requested = args["path"]
                .as_str()
                .ok_or(CapabilityError("tool_arguments_invalid"))?;
            let requested_path = Path::new(requested);
            let is_abs = requested_path.is_absolute();
            let joined = if is_abs {
                requested_path.to_path_buf()
            } else {
                workspace.join(requested)
            };
            let canonical = joined
                .canonicalize()
                .map_err(|_| CapabilityError("file_unavailable"))?;
            let in_workspace = canonical.starts_with(workspace);
            let in_data_home = canonical.starts_with(home);
            let worktree_root = workspace.starts_with(home.join("goal-plans/worktrees"));
            if canonical != joined
                || (in_data_home && !(worktree_root && in_workspace))
                || peer_runtime::harness::is_protected_runtime_path(&canonical)
            {
                return Err(CapabilityError("runtime_scope_mismatch"));
            }
            // Reuse the native read effect, including its second check on the
            // opened file and its protected resource admission.
            let mut providers = ProviderRegistry::for_project_agent();
            let allow = ["local.file.read".to_owned()];
            let projection = providers.project_for_mode(RuntimeMode::ProjectAgent, Some(&allow))?;
            let (read_root, read_path) = if in_workspace {
                (workspace, requested.to_owned())
            } else {
                let parent = canonical
                    .parent()
                    .ok_or(CapabilityError("runtime_scope_mismatch"))?;
                let file_name = canonical
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or(CapabilityError("file_unavailable"))?;
                (parent, file_name.to_owned())
            };
            let mut read_args = json!({"path": read_path});
            for (key, alias) in [("start_line", "startLine"), ("end_line", "endLine")] {
                if let Some(line) = args.get(key).or_else(|| args.get(alias)) {
                    read_args[key] = line.clone();
                }
            }
            return providers.prepare(&projection, "read_file", read_args, read_root, home);
        }
        if matches!(
            capability,
            GLOBAL_LIST | GLOBAL_INSPECT | GLOBAL_CREATE | MAIL | ROUTINE
        ) {
            return self.prepare_steward(capability, args, home);
        }
        let kind = match capability {
            READ if args["query"].is_string() => {
                self.reject_foreign_global_domain(&args)?;
                Effect::Read
            }
            PROPOSE
                if args["source"]["kind"] == "untrusted_external_agent"
                    && args["candidate"].is_string() =>
            {
                self.reject_foreign_global_domain(&args)?;
                Effect::Propose
            }
            PROGRESS
                if self.matter_id.as_deref() == args["matterId"].as_str()
                    && self.matter_id.is_some() =>
            {
                Effect::Progress
            }
            MATTER_LIST => {
                if !matches!(self.role, HarnessRole::Direct) && self.matter_id.is_none() {
                    return Err(CapabilityError("runtime_scope_mismatch"));
                }
                Effect::MatterList
            }
            MATTER_READ => {
                crate::matter::normalize_matter_read_offsets(&mut args);
                if args["matterId"]
                    .as_str()
                    .is_none_or(|id| id.trim().is_empty())
                {
                    return Err(CapabilityError("tool_arguments_invalid"));
                }
                if matches!(self.role, HarnessRole::Direct) {
                    Effect::MatterRead
                } else if self.bound_matter(&args) {
                    if self.run_matches(&args) {
                        Effect::MatterRead
                    } else {
                        return Err(CapabilityError("tool_arguments_invalid"));
                    }
                } else if self.matter_id.is_some() && args["runId"].is_null() {
                    Effect::MatterRead
                } else {
                    return Err(CapabilityError("tool_arguments_invalid"));
                }
            }
            MATTER_DISPATCH => {
                self.require_lead_matter_host()?;
                Effect::MatterDispatch
            }
            MATTER_POST => {
                if matches!(self.role, HarnessRole::Direct) {
                    self.require_lead_matter_host()?;
                    if args["matterId"]
                        .as_str()
                        .is_none_or(|id| id.trim().is_empty())
                    {
                        return Err(CapabilityError("tool_arguments_invalid"));
                    }
                    Effect::MatterPost
                } else if self.bound_matter(&args) && self.bound_run(&args) {
                    Effect::MatterPost
                } else {
                    return Err(CapabilityError("tool_arguments_invalid"));
                }
            }
            MATTER_SUBMIT if self.bound_matter(&args) && self.bound_run(&args) => {
                Effect::MatterSubmit
            }
            MATTER_CANCEL => {
                self.require_lead_matter_host()?;
                crate::matter::cancel_cleanup_flags(&args)
                    .map_err(|_| CapabilityError("INVALID_ARGUMENTS"))?;
                Effect::MatterCancel
            }
            MATTER_RESOLVE => {
                self.require_lead_matter_host()?;
                Effect::MatterResolve
            }
            MATTER_HANDOFF_RUN => {
                self.require_lead_matter_host()?;
                Effect::MatterHandoffRun
            }
            _ => return Err(CapabilityError("tool_arguments_invalid")),
        };
        Ok(Box::new(ControlEffect {
            kind,
            args,
            host: self.clone(),
            home: home.into(),
            admission: None,
        }))
    }
}

#[derive(Clone, Copy)]
enum Effect {
    Read,
    Propose,
    Progress,
    MatterList,
    MatterRead,
    MatterDispatch,
    MatterPost,
    MatterSubmit,
    MatterCancel,
    MatterResolve,
    MatterHandoffRun,
    Mail,
}

impl ExternalControlProvider {
    fn require_lead_matter_host(&self) -> Result<&MatterControlHost, CapabilityError> {
        if !matches!(self.role, HarnessRole::Direct) {
            return Err(CapabilityError("runtime_scope_mismatch"));
        }
        self.matter_host
            .as_ref()
            .ok_or(CapabilityError("runtime_scope_mismatch"))
    }
    fn bound_matter(&self, args: &Value) -> bool {
        self.matter_id.is_some() && self.matter_id.as_deref() == args["matterId"].as_str()
    }

    fn bound_run(&self, args: &Value) -> bool {
        args["runId"].as_str() == Some(self.run_id.as_str())
    }

    fn run_matches(&self, args: &Value) -> bool {
        match args["runId"].as_str() {
            Some(id) => id == self.run_id,
            None => !self.run_id.is_empty(),
        }
    }

    fn reject_foreign_global_domain(&self, args: &Value) -> Result<(), CapabilityError> {
        if args["domain"] == "global" && !self.is_global {
            Err(CapabilityError("runtime_scope_mismatch"))
        } else {
            Ok(())
        }
    }

    fn steward(&self) -> Result<&GlobalSteward, CapabilityError> {
        if !self.is_global {
            return Err(CapabilityError("runtime_scope_mismatch"));
        }
        self.steward
            .as_ref()
            .ok_or(CapabilityError("runtime_scope_mismatch"))
    }

    fn execution_state(
        &self,
        parent: Option<String>,
    ) -> Arc<Mutex<crate::provider::TurnExecutionState>> {
        Arc::new(Mutex::new(crate::provider::TurnExecutionState {
            workspace_id: self.workspace_id.clone(),
            workspace_path: self.root.clone(),
            conversation_id: self.conversation_id.clone(),
            turn_id: self.run_id.clone(),
            kind: "user".into(),
            bus_parent: parent,
            ..Default::default()
        }))
    }

    fn prepare_steward(
        &self,
        capability: &str,
        args: Value,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, CapabilityError> {
        let steward = self.steward()?.clone();
        match capability {
            GLOBAL_LIST | GLOBAL_INSPECT | GLOBAL_CREATE => {
                let id = match capability {
                    GLOBAL_LIST => super::global_tools::LIST,
                    GLOBAL_INSPECT => super::global_tools::INSPECT,
                    _ => super::global_tools::CREATE,
                };
                let mut tools = super::global_tools::GlobalTools {
                    home: home.to_path_buf(),
                    workspace_id: self.workspace_id.clone(),
                    conversation_id: self.conversation_id.clone(),
                    main_conversation_id: steward.main_conversation_id.clone(),
                    supervisor: Arc::clone(&steward.supervisor),
                    activities: Arc::clone(&steward.activities),
                    statuses: Arc::clone(&steward.statuses),
                    coordination: Arc::clone(&steward.coordination),
                    epoch: steward.epoch.clone(),
                    review_available: steward.review_available,
                };
                tools.prepare(id, args, &self.root, home)
            }
            MAIL => Ok(Box::new(ControlEffect {
                kind: Effect::Mail,
                args,
                host: self.clone(),
                home: home.into(),
                admission: None,
            })),
            ROUTINE => {
                let operation = args["operation"]
                    .as_str()
                    .ok_or(CapabilityError("tool_arguments_invalid"))?;
                let capability = match operation {
                    "list" => "local.routine.list",
                    "create" => "local.routine.create",
                    "update" => "local.routine.update",
                    "toggle" => "local.routine.toggle",
                    "delete" => "local.routine.delete",
                    "run_now" => "local.routine.run_now",
                    _ => return Err(CapabilityError("tool_arguments_invalid")),
                };
                let arguments = match args.get("arguments") {
                    None | Some(Value::Null) => json!({}),
                    Some(value) if value.is_object() => value.clone(),
                    Some(_) => return Err(CapabilityError("tool_arguments_invalid")),
                };
                let coordination = Arc::clone(&steward.coordination);
                let hooks = steward.routine_hooks.clone();
                let epoch = steward.epoch.clone();
                crate::routine_tools::RoutineEffect::prepare(
                    capability,
                    arguments,
                    home.to_path_buf(),
                    coordination,
                    self.execution_state(None),
                    hooks,
                    Some(epoch),
                )
            }
            _ => Err(CapabilityError("tool_arguments_invalid")),
        }
    }
}

struct ControlEffect {
    kind: Effect,
    args: Value,
    host: ExternalControlProvider,
    home: PathBuf,
    admission: Option<EffectAdmission>,
}

impl PreparedEffect for ControlEffect {
    fn args(&self) -> &Value {
        &self.args
    }
    fn admission(&mut self, port: EffectAdmission) {
        self.admission.replace(port);
    }
    fn permission(&self) -> ProviderPermission {
        if matches!(
            self.kind,
            Effect::Read | Effect::MatterList | Effect::MatterRead
        ) {
            ProviderPermission::Read
        } else {
            ProviderPermission::ProjectControl
        }
    }
    fn destructive_review(&self) -> Option<&'static str> {
        (matches!(self.kind, Effect::MatterCancel) && self.args["force"] == true)
            .then_some(crate::matter::tools::FORCE_CLEANUP_REVIEW)
    }
    fn requires_scoped_approval(&self) -> bool {
        match self.kind {
            Effect::Mail
            | Effect::MatterDispatch
            | Effect::MatterCancel
            | Effect::MatterResolve
            | Effect::MatterHandoffRun => true,
            Effect::MatterPost => matches!(self.host.role, HarnessRole::Direct),
            _ => false,
        }
    }
    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, CapabilityError> {
        Ok(vec![])
    }

    fn start(
        self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, CapabilityError> {
        if call.conversation_id() != self.host.conversation_id {
            return Err(CapabilityError("runtime_scope_mismatch"));
        }
        Ok(Box::pin(async move {
            let Some(gate) = self.admission.as_ref() else {
                return EffectOutcome::not_dispatched("runtime_approval_unavailable");
            };
            if let Err(error) = gate.check().await {
                return EffectOutcome::not_dispatched(error.0);
            }
            if cancel.is_cancelled() {
                return EffectOutcome::not_dispatched("CANCELLED");
            }
            if self
                .host
                .logical
                .as_ref()
                .is_some_and(|t| t.check().is_err())
            {
                return EffectOutcome::not_dispatched("foreground_attempt_fenced");
            }
            match self.execute(&call, &cancel) {
                Ok(output) => EffectOutcome {
                    status: "success",
                    output,
                    error: None,
                    input_diagnostic: None,
                    artifacts: vec![],
                    ended: true,
                    materialization: None,
                    not_dispatched: false,
                },
                Err(error) => {
                    if error.code == "PROFILE_UNAVAILABLE"
                        && let Ok(details) = serde_json::from_str::<Value>(&error.detail)
                    {
                        let mut outcome = EffectOutcome::not_dispatched(error.code);
                        outcome.output = json!({"details":details});
                        return outcome;
                    }
                    if matches!(self.kind, Effect::MatterDispatch)
                        && matches!(
                            error.code,
                            "TARGET_REPO_REQUIRED"
                                | "WORKTREE_REQUIRES_GIT_REPO"
                                | "INVALID_TARGET_REPO"
                                | "WORKTREE_ADMISSION_REJECTED"
                                | "WORKSPACE_WRITE_LOCKED"
                        )
                    {
                        let mut outcome = EffectOutcome::not_dispatched(error.code);
                        let details: Value =
                            serde_json::from_str(&error.detail).unwrap_or_default();
                        outcome.output = json!({"field":"target_repo","reasonCode":error.code,"effect":"not_dispatched"});
                        if let Some(repos) = details["candidateRepos"].as_array() {
                            outcome.output["candidateRepos"] = json!(
                                repos
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .filter(|s| !s.is_empty()
                                        && s.len() <= 128
                                        && !s.contains(['/', '\\', ':'])
                                        && !s.chars().any(char::is_control))
                                    .take(32)
                                    .collect::<Vec<_>>()
                            );
                        }
                        return outcome;
                    }
                    EffectOutcome::failed(error.code)
                }
            }
        }))
    }
}

impl ControlEffect {
    fn project_only_memory(&self) -> Result<bool, ProjectError> {
        match self.args["domain"].as_str() {
            None | Some("project") => Ok(true),
            Some("global") if self.host.is_global => Ok(false),
            Some("global") => Err(ProjectError::code("runtime_scope_mismatch")),
            Some(_) => Err(ProjectError::code("tool_arguments_invalid")),
        }
    }

    fn execute(
        &self,
        call: &ProviderCall,
        cancel: &CancellationToken,
    ) -> Result<Value, ProjectError> {
        let workspace = &self.host.workspace_id;
        let query = || {
            self.args["query"]
                .as_str()
                .ok_or_else(|| ProjectError::code("tool_arguments_invalid"))
        };
        match self.kind {
            Effect::Read => {
                let policy = memory::policy::effective_memory_policy(&self.home, workspace);
                let project_only = self.project_only_memory()?;
                let rows = memory::search::published(
                    &self.home,
                    &self.host.root,
                    &policy,
                    query()?,
                    5,
                    project_only,
                )?;
                Ok(json!({"items":rows.into_iter().filter_map(|row| {
                    let id = row["id"].as_str()?;
                    let text = row["text"].as_str()?;
                    (memory::memory_secret_reason(text).is_none()).then(||
                        json!({"id":id,"text":super::clip_utf8_bytes(text, 4096)}))
                }).collect::<Vec<_>>() }))
            }
            Effect::Propose => {
                let policy = memory::policy::effective_memory_policy(&self.home, workspace);
                let candidate = self.args["candidate"]
                    .as_str()
                    .ok_or_else(|| ProjectError::code("tool_arguments_invalid"))?;
                if !policy.allows_collection() || memory::memory_secret_reason(candidate).is_some()
                {
                    return Err(ProjectError::code("memory_proposal_unavailable"));
                }
                let scope = if self.project_only_memory()? {
                    MemoryScopeKey::project(workspace)
                        .map_err(|_| ProjectError::code("runtime_scope_mismatch"))?
                } else {
                    MemoryScopeKey::global()
                };
                let governance = memory::migration::open_memory_governance(&self.home)?;
                let id = format!(
                    "external-{}",
                    crate::sha256_json(&json!([workspace, self.args["source"], candidate]))
                );
                let now = crate::parse_iso_ms(&crate::now_iso()).unwrap_or_default();
                let record = CandidateRecord {
                    scope,
                    id: id.clone(),
                    revision: 1,
                    user_key: "local-user".into(),
                    preference_key: None,
                    channel: CandidateChannel::Verification,
                    state: CandidateState::Pending,
                    payload: Some(
                        json!({"sourceKind":"untrusted_external_agent","source":self.args["source"],"text":candidate}),
                    ),
                    refs: vec![],
                    created_ms: now,
                    updated_ms: now,
                };
                if governance
                    .candidate(&record.scope, &id)
                    .map_err(|error| ProjectError::code(error.as_str()))?
                    .is_none()
                {
                    governance
                        .save_candidate(&record, &|| cancel.is_cancelled())
                        .map_err(|error| ProjectError::code(error.as_str()))?;
                }
                Ok(json!({"proposalId":id}))
            }
            Effect::Mail => {
                let steward = self
                    .host
                    .steward
                    .as_ref()
                    .ok_or_else(|| ProjectError::code("runtime_scope_mismatch"))?;
                if !self.host.is_global {
                    return Err(ProjectError::code("runtime_scope_mismatch"));
                }
                if !steward
                    .coordination
                    .holds_generation(&self.host.workspace_id, &steward.epoch)
                {
                    return Err(ProjectError::code("LEASE_REQUIRED"));
                }
                let mut arguments = self.args.clone();
                let parent = arguments
                    .as_object_mut()
                    .and_then(|object| object.remove("parentDeliveryId"))
                    .and_then(|value| value.as_str().map(str::to_owned))
                    .filter(|value| !value.is_empty());
                let state = self.host.execution_state(parent);
                let state = state
                    .lock()
                    .map_err(|_| ProjectError::code("TURN_UNAVAILABLE"))?;
                crate::bot_bus::tools::execute(
                    steward.supervisor.scheduler().bus()?,
                    "local.bus.send",
                    &arguments,
                    &state,
                    &steward.epoch,
                )
            }
            Effect::Progress => {
                let matter = self
                    .host
                    .matter_id
                    .as_deref()
                    .ok_or_else(|| ProjectError::code("runtime_scope_mismatch"))?;
                MatterService::new(&self.home)
                    .record_external_progress(
                        workspace,
                        matter,
                        call.tool_call_id(),
                        &self.args,
                        cancel,
                    )
                    .map_err(|_| ProjectError::code("matter_update_unavailable"))
            }
            Effect::MatterList => {
                let service = MatterService::new(&self.home);
                let include_closed = self.args["includeClosed"].as_bool().unwrap_or(false);
                let limit = self.args["limit"].as_u64().unwrap_or(20).clamp(1, 50) as u32;
                if !matches!(self.host.role, HarnessRole::Direct) {
                    return service
                        .matter_list_worker_reference(workspace, include_closed, limit)
                        .map_err(|error| ProjectError::code(error_code(&error)));
                }
                let listed = service
                    .list(
                        workspace,
                        &ListPage {
                            limit: Some(limit),
                            ..Default::default()
                        },
                    )
                    .map_err(|error| ProjectError::code(error_code(&error)))?;
                let summarize = |group: &str| -> Vec<Value> {
                    listed[group]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(limit as usize)
                        .map(|row| summarize_matter_row(&service, workspace, row))
                        .collect()
                };
                let mut out = json!({
                    "ok": true,
                    "needsYou": summarize("needsYou"),
                    "active": summarize("active"),
                });
                if include_closed {
                    let mut closed = summarize("delivered");
                    closed.extend(summarize("cancelled"));
                    closed.truncate(limit as usize);
                    out["closed"] = json!(closed);
                }
                Ok(out)
            }
            Effect::MatterRead => {
                let service = MatterService::new(&self.home);
                let mut output = if matches!(self.host.role, HarnessRole::Direct) {
                    let raw = self.args["matterId"]
                        .as_str()
                        .ok_or_else(|| ProjectError::code("tool_arguments_invalid"))?;
                    let matter_id = service
                        .resolve_matter_id(workspace, raw)
                        .map_err(|error| ProjectError::code(error_code(&error)))?;
                    let mut args = self.args.clone();
                    args["matterId"] = json!(matter_id);
                    service
                        .matter_read(workspace, &args)
                        .map_err(|error| ProjectError::code(error_code(&error)))
                } else {
                    let raw = self.args["matterId"]
                        .as_str()
                        .ok_or_else(|| ProjectError::code("tool_arguments_invalid"))?;
                    let resolved_id = service
                        .resolve_matter_id(workspace, raw)
                        .map_err(|error| ProjectError::code(error_code(&error)))?;
                    if self.host.matter_id.as_deref() == Some(resolved_id.as_str()) {
                        let matter = self.bound()?;
                        let mut bound_args = self.args.clone();
                        bound_args["matterId"] = json!(matter);
                        service
                            .matter_read_bound(
                                workspace,
                                &bound_args,
                                self.host.spec_binding.as_ref(),
                            )
                            .map_err(|error| ProjectError::code(error_code(&error)))
                            .map(|mut value| {
                                value["matterId"] = json!(matter);
                                value["runId"] = json!(self.host.run_id);
                                value
                            })
                    } else {
                        service
                            .matter_read_worker_reference(workspace, &self.args)
                            .map_err(|error| ProjectError::code(error_code(&error)))
                    }
                }?;
                for key in ["activeRun", "latestRun"] {
                    if let Some(run) = output[key].as_object_mut() {
                        run.remove("worktreePath");
                    }
                }
                Ok(output)
            }
            Effect::MatterDispatch => {
                let host = self.live_matter_host()?;
                let turn = LiveDispatch {
                    scope: workspace,
                    workspace: &self.host.root,
                    conversation_id: &self.host.conversation_id,
                    anchors: &host.anchors,
                    holds_lease: host.holds_lease,
                };
                let receipt = MatterService::new(&self.home)
                    .dispatch_in_turn(&host.supervisor, &turn, &self.args, &self.host.run_id)
                    .map_err(|error| match error {
                        crate::matter::MatterError::RuntimeRejected(error) => error,
                        _ => ProjectError::code(error_code(&error)),
                    })?;
                if let Ok(mut effects) = host.effects.lock() {
                    effects.record_spawned(&receipt);
                }
                Ok(receipt)
            }
            Effect::MatterPost => {
                if matches!(self.host.role, HarnessRole::Direct) {
                    let host = self.live_matter_host()?;
                    let (receipt, delivered) = MatterService::new(&self.home)
                        .post_supervised_with_delivery(
                            &host.supervisor,
                            workspace,
                            host.holds_lease,
                            &self.args,
                        )
                        .map_err(|error| ProjectError::code(error_code(&error)))?;
                    if let Ok(mut effects) = host.effects.lock() {
                        effects.record_messaged(&receipt, delivered);
                    }
                    Ok(receipt)
                } else {
                    self.bound()?;
                    let mut args = self.args.clone();
                    args["authorRole"] = json!("worker");
                    MatterService::new(&self.home)
                        .matter_post_with_authority(
                            workspace,
                            &args,
                            "worker",
                            self.host
                                .delivery_authority
                                .get()
                                .copied()
                                .map(|(epoch, token)| (self.host.run_id.as_str(), epoch, token)),
                        )
                        .map_err(|error| ProjectError::code(error_code(&error)))
                }
            }
            Effect::MatterSubmit => {
                self.bound()?;
                let service = MatterService::new(&self.home);
                match self.host.delivery_authority.get().copied() {
                    Some((epoch, token)) => {
                        service.stage_worker_delivery(workspace, &self.args, epoch, token)
                    }
                    None if self.host.spec_binding.is_some() => {
                        return Err(ProjectError::code("LEASE_REQUIRED"));
                    }
                    None => service.matter_submit(workspace, &self.args, false),
                }
                .map_err(|error| ProjectError::code(error_code(&error)))
            }
            Effect::MatterCancel => {
                let host = self.live_matter_host()?;
                let receipt = MatterService::new(&self.home)
                    .cancel_supervised(&host.supervisor, workspace, host.holds_lease, &self.args)
                    .map_err(|error| ProjectError::code(error_code(&error)))?;
                if let Ok(mut effects) = host.effects.lock() {
                    effects.record_change(&receipt);
                }
                Ok(receipt)
            }
            Effect::MatterResolve => {
                let host = self.live_matter_host()?;
                let receipt = MatterService::new(&self.home)
                    .resolve_supervised(
                        &host.supervisor,
                        workspace,
                        host.holds_lease,
                        &self.host.conversation_id,
                        &self.args,
                    )
                    .map_err(|error| ProjectError::code(error_code(&error)))?;
                if let Ok(mut effects) = host.effects.lock() {
                    effects.record_change(&receipt);
                }
                Ok(receipt)
            }
            Effect::MatterHandoffRun => {
                let host = self.live_matter_host()?;
                let service = MatterService::new(&self.home);
                let raw = self.args["matterId"]
                    .as_str()
                    .ok_or_else(|| ProjectError::code("tool_arguments_invalid"))?;
                let matter_id = service
                    .resolve_matter_id(workspace, raw)
                    .map_err(|error| ProjectError::code(error_code(&error)))?;
                let mut args = self.args.clone();
                args["matterId"] = json!(matter_id);
                let turn = LiveDispatch {
                    scope: workspace,
                    workspace: &self.host.root,
                    conversation_id: &self.host.conversation_id,
                    anchors: &host.anchors,
                    holds_lease: host.holds_lease,
                };
                let mut receipt = service
                    .handoff_supervised(&host.supervisor, &turn, &args)
                    .map_err(|error| ProjectError::code(error_code(&error)))?;
                if let Some(fields) = receipt.as_object_mut() {
                    fields.remove("worktree");
                    fields.remove("leaseToken");
                }
                if let Some(pack) = receipt.get_mut("handoff").and_then(Value::as_object_mut) {
                    // Older idempotency receipts can contain host paths.
                    pack.remove("brief");
                    for artifact in pack.values_mut().filter_map(Value::as_object_mut) {
                        artifact.remove("absolutePath");
                    }
                }
                if let Ok(mut effects) = host.effects.lock() {
                    effects.record_spawned(&receipt);
                }
                Ok(receipt)
            }
        }
    }

    fn live_matter_host(&self) -> Result<&MatterControlHost, ProjectError> {
        if !matches!(self.host.role, HarnessRole::Direct) {
            return Err(ProjectError::code("runtime_scope_mismatch"));
        }
        let host = self
            .host
            .matter_host
            .as_ref()
            .ok_or_else(|| ProjectError::code("runtime_scope_mismatch"))?;
        if !host.holds_lease
            || !host
                .coordination
                .holds_generation(&self.host.workspace_id, &host.epoch)
        {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        Ok(host)
    }

    fn bound(&self) -> Result<&str, ProjectError> {
        self.host
            .matter_id
            .as_deref()
            .filter(|id| self.args["matterId"].as_str() == Some(*id))
            .filter(|_| match self.args["runId"].as_str() {
                Some(id) => id == self.host.run_id,
                None => !self.host.run_id.is_empty(),
            })
            .ok_or_else(|| ProjectError::code("runtime_scope_mismatch"))
    }
}

// Reserve space for the broker envelope and its Evidence reference.
const CONTROL_OUTPUT_BYTES: usize = MAX_CONTROL_RESULT_BYTES - 1024;

pub(super) fn project_control_output(call: &ControlCall, mut output: Value) -> Value {
    match call {
        ControlCall::GlobalBotInspect { .. } => {
            return super::global_tools::trim_inspect(
                output,
                super::global_tools::fits_control_observation,
            );
        }
        // The list builds its nextCursor while bounding the page to the
        // transport budget, so the broker must return that page intact.
        ControlCall::GlobalBotsList { .. } => return output,
        _ => {}
    }
    if output.to_string().len() <= CONTROL_OUTPUT_BYTES {
        return output;
    }
    match call {
        ControlCall::MatterRead { after_seq, .. } => trim_matter_read(output, *after_seq),
        ControlCall::WorkspaceRead { .. } => trim_workspace_read(output),
        ControlCall::MatterCancel { .. } => {
            if let Some(receipt) = output["worktreeCleanup"].as_object_mut() {
                receipt.remove("targets");
                output["worktree"] = output["worktreeCleanup"].clone();
            }
            output["outputTruncated"] = json!(true);
            output
        }
        ControlCall::MatterList { .. } => {
            let groups = ["needsYou", "active", "closed"].map(|key| {
                let rows = output.get_mut(key).and_then(|rows| rows.as_array_mut());
                (key, rows.map(std::mem::take))
            });
            output["outputTruncated"] = json!(true);
            output["readHint"] =
                json!("Use a smaller limit or omit include_closed to narrow the list.");
            let mut remaining = CONTROL_OUTPUT_BYTES.saturating_sub(output.to_string().len());
            for (key, rows) in groups {
                if let Some(mut rows) = rows {
                    retain_prefix(&mut rows, &mut remaining);
                    output[key] = json!(rows);
                }
            }
            output
        }
        _ => {
            keep_output_fields(
                &mut output,
                &[
                    "ok",
                    "status",
                    "matterId",
                    "runId",
                    "number",
                    "revision",
                    "lifecycleState",
                    "scope",
                    "deduped",
                    "worktreeCleanup",
                    "deliveryId",
                    "workspaceId",
                ],
            );
            output["outputTruncated"] = json!(true);
            output
        }
    }
}

fn trim_workspace_read(mut output: Value) -> Value {
    let content = std::mem::take(&mut output["content"]);
    let text = content.as_str().unwrap_or_default();
    let start = output["start_line"].as_u64().unwrap_or(1);
    output["contentTruncated"] = json!(true);
    output["readHint"] = json!(
        "A line exceeds the response budget. Its remaining bytes cannot be read by line range. Use start_line and end_line to read later lines."
    );
    // Reserve room for the continuation and either hint before picking the prefix.
    output["nextStartLine"] = json!(start + text.len() as u64);
    let budget = CONTROL_OUTPUT_BYTES.saturating_sub(output.to_string().len());
    let prefix = bounded_json_text(text, budget);
    // Include a delimiter immediately after the prefix when the complete line fits.
    let scan = &text.as_bytes()[..text.len().min(prefix.len() + 1)];
    let (page, lines, more_lines) =
        if let Some(newline) = scan.iter().rposition(|&byte| byte == b'\n') {
            output["readHint"] =
                json!("Pass nextStartLine as start_line and use end_line to bound the next page.");
            let end = newline + 1;
            let lines = scan[..end].iter().filter(|&&byte| byte == b'\n').count() as u64;
            (&prefix[..prefix.len().min(end)], lines, end < text.len())
        } else {
            (prefix, 1, text.split_terminator('\n').nth(1).is_some())
        };
    let next = start + lines;
    if let Some(last) = output.get_mut("end_line") {
        *last = json!(next - 1);
    }
    if more_lines
        || output["total_lines"]
            .as_u64()
            .is_some_and(|total| next <= total)
    {
        output["nextStartLine"] = json!(next);
    } else {
        output
            .as_object_mut()
            .expect("workspace read object")
            .remove("nextStartLine");
    }
    output["content"] = json!(page);
    output
}

fn trim_matter_read(mut output: Value, after_seq: i64) -> Value {
    let mut events = output["events"]
        .as_array_mut()
        .map(std::mem::take)
        .unwrap_or_default();
    let original_count = events.len();
    // Prioritize complete artifact pages over events and large optional metadata.
    if output.to_string().len() > CONTROL_OUTPUT_BYTES - 1024 {
        keep_output_fields(
            &mut output,
            &[
                "ok",
                "matterId",
                "number",
                "revision",
                "briefRevision",
                "lifecycleState",
                "waitingOn",
                "status",
                "activeRunId",
                "activeRun",
                "latestRun",
                "runId",
                "latestSeq",
                "reportContent",
                "reportBytes",
                "reportTruncated",
                "reportOffset",
                "reportNextOffset",
                "specContent",
                "specBytes",
                "specTruncated",
                "specOffset",
                "specNextOffset",
                "specArtifact",
                "latestReportArtifact",
                "readHint",
            ],
        );
        output["metadataTruncated"] = json!(true);
    }
    if output.to_string().len() > CONTROL_OUTPUT_BYTES - 1024 {
        for (content, offset, next, truncated) in [
            (
                "reportContent",
                "reportOffset",
                "reportNextOffset",
                "reportTruncated",
            ),
            (
                "specContent",
                "specOffset",
                "specNextOffset",
                "specTruncated",
            ),
        ] {
            if let Some(text) = output[content].as_str() {
                let prefix = bounded_json_text(text, (CONTROL_OUTPUT_BYTES - 4096) / 2);
                if prefix.len() < text.len() {
                    let end = output[offset].as_u64().unwrap_or(0) + prefix.len() as u64;
                    output[content] = json!(prefix);
                    output[next] = json!(end);
                    output[truncated] = json!(true);
                }
            }
        }
    }
    let mut remaining = (CONTROL_OUTPUT_BYTES - 512).saturating_sub(output.to_string().len());
    let summarize_first = output.get("reportContent").is_none()
        && output.get("specContent").is_none()
        && events
            .first()
            .is_some_and(|event| event.to_string().len() >= remaining);
    if summarize_first {
        // Even a single exceptionally large event must allow the cursor to advance.
        keep_output_fields(
            &mut events[0],
            &["seq", "eventId", "kind", "artifactPath", "artifactSha256"],
        );
        events[0]["truncated"] = json!(true);
    }
    retain_prefix(&mut events, &mut remaining);
    if events.len() < original_count || summarize_first {
        let next = events
            .last()
            .and_then(|event| event["seq"].as_i64())
            .unwrap_or(after_seq);
        output["eventsTruncated"] = json!(true);
        output["nextAfterSeq"] = json!(next);
        output["eventsReadHint"] = json!(
            "Pass nextAfterSeq as after_seq. If no event fits, omit include_report and include_spec and use limit: 1."
        );
    }
    output["events"] = json!(events);
    output
}

fn keep_output_fields(output: &mut Value, fields: &[&str]) {
    if let Some(object) = output.as_object_mut() {
        object.retain(|key, _| fields.contains(&key.as_str()));
    }
}

fn retain_prefix(rows: &mut Vec<Value>, remaining: &mut usize) {
    let count = rows
        .iter()
        .take_while(|row| {
            let bytes = row.to_string().len() + 1; // include the separating comma
            if bytes > *remaining {
                return false;
            }
            *remaining -= bytes;
            true
        })
        .count();
    rows.truncate(count);
}

fn bounded_json_text(text: &str, budget: usize) -> &str {
    // A string's JSON size is monotonic over complete UTF-8 prefixes.
    let mut low = 0;
    let mut high = text.len().min(budget);
    while low < high {
        let middle = (low + high).div_ceil(2);
        let prefix = super::clip_utf8_bytes(text, middle);
        if serde_json::to_vec(prefix).is_ok_and(|encoded| encoded.len() <= budget) {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    super::clip_utf8_bytes(text, low)
}

fn list_run_summary(mut summary: Value) -> Value {
    keep_output_fields(
        &mut summary,
        &[
            "runId",
            "sessionId",
            "state",
            "hostStatus",
            "engine",
            "model",
            "effort",
            "startedAt",
            "endedAt",
        ],
    );
    summary
}

fn summarize_matter_row(service: &MatterService, workspace: &str, row: &Value) -> Value {
    let matter_id = row["matterId"].as_str().unwrap_or_default();
    let mut item = json!({
        "matterId": row["matterId"],
        "number": row["number"],
        "title": row["title"],
        "status": row["status"],
        "lifecycleState": row["lifecycleState"],
        "revision": row["revision"],
        "activeRunId": row["activeRunId"],
        "latestRunHostStatus": row["latestRunHostStatus"],
        "updatedAt": row["updatedAt"],
    });
    if !matter_id.is_empty()
        && let Ok(detail) = service.get(
            workspace,
            matter_id,
            &DetailPage {
                run_limit: Some(1),
                activity_limit: Some(1),
                ..Default::default()
            },
        )
    {
        if let Some(run) = detail["runs"].as_array().and_then(|runs| runs.first()) {
            item["latestRun"] = list_run_summary(summarize_run(run));
        }
        if detail["matter"]["latestReportArtifact"].is_object() {
            item["reportReady"] = json!(true);
            item["reportHint"] = json!("Use matter_read with include_report=true.");
        }
    }
    item
}

fn error_code(error: &crate::matter::MatterError) -> &'static str {
    match error {
        crate::matter::MatterError::Rejected(code) => code,
        crate::matter::MatterError::RuntimeRejected(err) => err.code,
        crate::matter::MatterError::Store(
            peer_store::matter::MatterStoreError::OperationConflict,
        ) => "OPERATION_CONFLICT",
        crate::matter::MatterError::Store(
            peer_store::matter::MatterStoreError::RevisionConflict { .. },
        ) => "REVISION_CONFLICT",
        crate::matter::MatterError::Store(peer_store::matter::MatterStoreError::NotFound) => {
            "NOT_FOUND"
        }
        crate::matter::MatterError::ArtifactTooLarge { .. } => "matter_artifact_too_large",
        _ => "MATTER_UNAVAILABLE",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matter::{MatterService, admit_external_run, auto_submit_external};
    use peer_runtime::providers::ProviderCall;
    use peer_runtime::{
        CancellationToken,
        conversation_host::{DirectTurnOptions, NativeConversationRuntime},
        model::ModelToolCall,
        session_host::{LocalPermissionDecision, PermissionInput},
    };
    use std::{future::Future, pin::Pin, process::Command, sync::Mutex};

    const SCOPE: &str = "ws-adr159";

    fn git_change() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let base = seed_dispatch_repo(dir.path());
        (dir, base)
    }

    fn seed_dispatch_repo(dir: &Path) -> String {
        std::fs::create_dir_all(dir).unwrap();
        let run = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(dir)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        run(&["init"]);
        run(&["config", "user.email", "dev@example.com"]);
        run(&["config", "user.name", "Dev"]);
        std::fs::write(dir.join("note.txt"), "one\n").unwrap();
        run(&["add", "note.txt"]);
        run(&["commit", "-m", "base"]);
        let base = String::from_utf8(
            Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        std::fs::write(dir.join("note.txt"), "one\ntwo\n").unwrap();
        run(&["add", "note.txt"]);
        run(&["commit", "-m", "edit"]);
        base.trim().to_owned()
    }

    const LATEST_UNREAD: &str = "LATEST_UNREAD_REPLY_2026_12_11";
    const LATEST_AT: &str = "2026-12-11T00:18:00.000Z";

    #[tokio::test]
    async fn global_steward_reads_latest_unread_on_native_and_mcp_http() {
        use crate::runner::global_tools::{GlobalTools, INSPECT};
        use peer_protocol::runtime_manifest::RuntimePermissionLevel;
        use peer_runtime::control_mcp::{
            ControlBroker, ControlTool, McpScopeSpec, PeerControlMcpServer,
            project_control_capabilities,
        };

        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let target = host
            .registry()
            .register(folder.path().to_str().unwrap(), None)
            .unwrap();
        let active = "target-source";
        host.profiles()
            .create(&crate::CreateBotProfile {
                workspace_id: &target.workspace_id,
                display_name: "Target Bot",
                managed: false,
                agent_conversation_id: active,
                avatar_salt: "",
            })
            .unwrap();
        for id in [active, "detached"] {
            host.conversations()
                .create_project_conversation(
                    &peer_store::NewProjectConversation {
                        id: Some(id),
                        title: "Target Bot",
                        workspace_id: &target.workspace_id,
                        workspace_path: folder.path().to_str(),
                        role: "project_agent",
                        parent_conversation_id: None,
                        mode: "project_agent",
                        created_at: "2026-12-01T00:00:00.000Z",
                    },
                    None,
                    None,
                )
                .unwrap();
        }
        crate::routines::RoutineService::new(home.path())
            .create(
                "item-355-scheduled-check",
                serde_json::from_value(json!({
                    "name":"Scheduled check","prompt":"ROUTINE_PRIVATE_PROMPT",
                    "trigger":{"kind":"manual"},
                    "targetKind":"bot","targetId":target.workspace_id,"outputMode":"chat_only",
                    "enabled":true,"misfirePolicy":"skip_to_next"
                }))
                .unwrap(),
                chrono::Utc::now(),
            )
            .unwrap();
        let old_at = "2026-12-05T12:00:00.000Z";
        let store = host.conversations();
        let append = |conversation: &str, id: &str, role: &str, text: &str, at: &str| {
            let kind = if role == "user" {
                "user_input"
            } else {
                "agent_reply"
            };
            store
                .append_message_idempotent(
                    conversation,
                    &json!({
                        "id":id,"createdAt":at,"role":role,"kind":kind,"content":text,
                    }),
                    at,
                    None,
                )
                .unwrap();
        };
        append("detached", "root-only", "user", "STALE_ROOT_THREAD", old_at);
        let old_text = "旧日期的公开进度。".repeat(65);
        assert!(old_text.len() * 90 > 80 * 1024);
        for index in 0..90 {
            append(active, &format!("prior-{index}"), "user", &old_text, old_at);
        }
        append(
            active,
            "large-old",
            "assistant",
            &"长篇公开内容。".repeat(10_000),
            old_at,
        );
        let long = format!("长回复的安全开头。{}", "接下来核对进度。".repeat(700));
        assert!((12 * 1024..32 * 1024).contains(&long.len()));
        append(
            active,
            "long-reply",
            "assistant",
            &long,
            "2026-12-11T00:17:54.000Z",
        );
        let fragmented = format!("分片回复的安全开头。{}", "接下来核对进度。".repeat(1800));
        assert!(fragmented.len() > 32 * 1024);
        append(
            active,
            "fragmented-reply",
            "assistant",
            &fragmented,
            "2026-12-11T00:17:55.000Z",
        );
        append(
            active,
            "code-only",
            "assistant",
            "```rust\nSOURCE_SENTINEL\n```",
            "2026-12-11T00:17:56.000Z",
        );
        append(
            active,
            "credential",
            "assistant",
            "apiKey=sk-123456789012abcdef",
            "2026-12-11T00:17:57.000Z",
        );
        for (id, at, content) in [
            ("attachment-only", "2026-12-11T00:17:58.000Z", ""),
            (
                "latest-question",
                "2026-12-11T00:17:59.000Z",
                "看看这个样式",
            ),
        ] {
            store.append_message_idempotent(active, &json!({
                "id":id,"createdAt":at,"role":"user","kind":"user_input","content":content,
                "attachments":[{"id":"image","kind":"image","dataUrl":"data:image/png;base64,ATTACHMENT_IMAGE_SENTINEL",
                    "name":"ATTACHMENT_NAME_SENTINEL","text":"ATTACHMENT_TEXT_SENTINEL"}]
            }), at, None).unwrap();
        }
        append(
            active,
            "latest-unread",
            "assistant",
            &format!(
                "{LATEST_UNREAD} 已验证\n  - 子列表进度\n```json\n{{\"code\":\"SOURCE_SENTINEL\"}}\n```\n继续回归"
            ),
            LATEST_AT,
        );
        drop(host);
        peer_store::matter::MatterStore::new(home.path())
            .create_legacy_fixture()
            .unwrap();
        let offline = peer_store::matter::v10::cutover::OfflineIsolation::acquire(
            home.path(),
            true,
            true,
            true,
        )
        .unwrap();
        crate::vnext::offline::migrate(&offline).unwrap();
        drop(offline);
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let global = host.ensure_global_bot().unwrap();
        host.ensure_lease(&global.workspace_id).unwrap();
        let main = host.logical_main(&global.profile).unwrap();
        let workspace = global.workspace_id;
        let root = home.path().join("global-workspace").canonicalize().unwrap();
        let epoch = host.coordination().lease_epoch(&workspace).unwrap();
        let tools = GlobalTools {
            home: home.path().to_path_buf(),
            workspace_id: workspace.clone(),
            conversation_id: main.clone(),
            main_conversation_id: main.clone(),
            supervisor: Arc::clone(host.runner().supervisor()),
            activities: Arc::default(),
            statuses: Arc::default(),
            coordination: Arc::clone(host.coordination()),
            epoch: epoch.clone(),
            review_available: false,
        };
        tools
            .statuses
            .lock()
            .unwrap()
            .insert(target.workspace_id.clone(), "idle".into());
        let lease = || host.holds_lease(&workspace);
        let cancel = CancellationToken::new();
        let make_runtime = || {
            NativeConversationRuntime::new(
                home.path(),
                crate::verifier::delegated_access(home.path(), &workspace).unwrap(),
            )
        };
        let mut review = Review {
            decision: LocalPermissionDecision::Approve,
            prompts: Arc::default(),
        };
        let assert_latest = |output: &Value| {
            assert_eq!(output["ok"], true, "{output}");
            assert_eq!(output["bot"]["workspaceId"], target.workspace_id);
            assert_eq!(output["bot"]["unread"], 1);
            assert_eq!(output["bot"]["agentStatus"], "idle");
            assert_eq!(output["routines"][0]["name"], "Scheduled check");
            assert_eq!(output["hasOlderMessages"], true);
            let messages = output["conversation"].as_array().unwrap();
            assert_eq!(
                messages.last().unwrap()["summary"],
                format!("{LATEST_UNREAD} 已验证 - 子列表进度 继续回归")
            );
            assert_eq!(messages.last().unwrap()["at"], LATEST_AT);
            assert_eq!(messages.last().unwrap()["role"], "assistant");
            for (row, expected) in messages
                .iter()
                .rev()
                .skip(1)
                .zip(["看看这个样式", "[含附件]"])
            {
                assert_eq!(row["summary"], expected);
                assert_eq!(row["hasAttachments"], true);
            }
            for (row, expected) in messages
                .iter()
                .rev()
                .skip(3)
                .zip(["分片回复的安全开头。", "长回复的安全开头。"])
            {
                let preview = row["summary"].as_str().unwrap();
                assert!(preview.starts_with(expected));
                assert!(preview.len() <= 320);
                assert_eq!(row["summaryTruncated"], true);
            }
            assert!(messages.windows(2).all(|pair| {
                pair[0]["seq"].as_u64() < pair[1]["seq"].as_u64()
                    && pair[0]["at"].as_str() <= pair[1]["at"].as_str()
            }));
            assert_eq!(output["olderBeforeSeq"], messages[0]["seq"]);
            let response = output.to_string();
            for private in [
                "STALE_ROOT_THREAD",
                "ROUTINE_PRIVATE_PROMPT",
                "SOURCE_SENTINEL",
                "ATTACHMENT_",
                "dataUrl",
                "sk-123456789012abcdef",
            ] {
                assert!(!response.contains(private));
            }
        };
        let assert_older = |output: &Value, before: u64| {
            let messages = output["conversation"].as_array().unwrap();
            let last = messages.last().unwrap();
            assert!(last["seq"].as_u64().unwrap() < before);
            assert_eq!(last["at"], old_at);
            assert!(last["summary"].as_str().unwrap().starts_with("旧日期"));
        };
        let native_allow = [INSPECT.to_owned()];
        let ctx = crate::runner::logical::LogicalTurn::fixture(&host, &workspace, "native-355");
        let runtime = make_runtime().with_foreground_session(Some(ctx.session.clone()));
        let mut native = runtime
            .begin_direct_turn_with_providers(
                DirectTurnOptions {
                    workspace_id: &workspace,
                    workspace: &root,
                    conversation_id: &main,
                    turn_id: "native-355",
                    host_epoch: &epoch,
                    holds_lease: &lease,
                    allowlist: &native_allow,
                },
                &mut review,
                None,
                &cancel,
                vec![Box::new(tools.clone())],
            )
            .await
            .unwrap();
        let result = native
            .execute(ModelToolCall {
                name: "inspect_project_bot".into(),
                arguments: json!({"workspaceId":target.workspace_id}),
                native_chat: None,
            })
            .await
            .unwrap();
        let output = &result.result["output"];
        assert_latest(output);
        assert_eq!(
            result.result["evidence"]["observation"]["hasNextPage"],
            true
        );
        assert_eq!(output["conversation"].as_array().unwrap().len(), 20);
        let before = output["olderBeforeSeq"].as_u64().unwrap();
        let older = native
            .execute(ModelToolCall {
                name: "inspect_project_bot".into(),
                arguments: json!({"workspaceId":target.workspace_id,"beforeSeq":before}),
                native_chat: None,
            })
            .await
            .unwrap();
        assert_older(&older.result["output"], before);
        native.finish().await.unwrap();
        ctx.close_fixture();

        let scope = McpScopeSpec {
            group_principal: None,
            bot_id: workspace.clone(),
            workspace_id: workspace.clone(),
            run_id: "mcp-355".into(),
            attempt_id: "attempt-355".into(),
            instance_id: "acp-antigravity".into(),
            role: HarnessRole::Direct,
            matter_id: None,
            session_id: Some(main.clone()),
            spec_path: None,
            report_target_path: None,
            allowed_tools: [ControlTool::GlobalBotInspect, ControlTool::GlobalBotsList].into(),
            permission_tier: RuntimePermissionLevel::Ask,
            allow_global_memory: true,
            mail: None,
        };
        let allowlist = project_control_capabilities(&scope);
        let manifest = peer_runtime::manifest::ManifestCatalog::get("antigravity_acp").unwrap();
        let broker = Arc::new(ControlBroker::new(project_control_output));
        let server = PeerControlMcpServer::mount(manifest, scope, broker.clone()).unwrap();
        let mount = server.bind_http().await.unwrap();
        let provider = ExternalControlProvider {
            logical: None,
            workspace_id: workspace.clone(),
            conversation_id: main.clone(),
            root: root.clone(),
            role: HarnessRole::Direct,
            matter_id: None,
            run_id: "mcp-355".into(),
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global: true,
            steward: Some(GlobalSteward {
                supervisor: tools.supervisor,
                activities: tools.activities,
                statuses: tools.statuses,
                coordination: tools.coordination,
                epoch: epoch.clone(),
                review_available: false,
                routine_hooks: Default::default(),
                main_conversation_id: main.clone(),
            }),
            matter_host: None,
            task_commit: None,
        };
        let ctx = crate::runner::logical::LogicalTurn::fixture(&host, &workspace, "mcp-355");
        let runtime = make_runtime().with_foreground_session(Some(ctx.session.clone()));
        let mut external = runtime
            .begin_direct_turn_with_providers(
                DirectTurnOptions {
                    workspace_id: &workspace,
                    workspace: &root,
                    conversation_id: &main,
                    turn_id: "mcp-355",
                    host_epoch: &epoch,
                    holds_lease: &lease,
                    allowlist: &allowlist,
                },
                &mut review,
                None,
                &cancel,
                vec![Box::new(provider)],
            )
            .await
            .unwrap();
        let addr = mount.local_addr();
        let token = mount.bearer_token();
        broker.drive(&mut external, async {
            let (status, _) = http_post_json(addr, token, json!({
                "jsonrpc":"2.0","id":1,"method":"initialize","params":{
                    "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test-acp","version":"1.0"}
                }
            })).await;
            assert_eq!(status, 200);
            let (status, _) = http_post_json(addr, token, json!({
                "jsonrpc":"2.0","method":"notifications/initialized"
            })).await;
            assert!((200..300).contains(&status));
            let call = |name: &str, arguments: Value| {
                let request = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                    "name":name,"arguments":arguments
                }});
                async move {
                    let (status, body) = http_post_json(addr, token, request).await;
                    assert_eq!(status, 200);
                    assert!(body.len() <= MAX_CONTROL_RESULT_BYTES, "HTTP body: {}", body.len());
                    assert!(!body.contains("local_tool_result_ref"));
                    assert!(!body.contains("read_tool_result"));
                    let result: Value = serde_json::from_str(&body).unwrap();
                    let text = result["result"]["content"][0]["text"].as_str().unwrap();
                    let receipt: Value = serde_json::from_str(text).unwrap();
                    assert_eq!(receipt, result["result"]["structuredContent"]);
                    assert!(receipt["evidenceRef"].as_str().unwrap().starts_with("tool-result://mcp-"));
                    receipt["output"].clone()
                }
            };
            let listed = call("global_bots_list", json!({})).await;
            assert_eq!(listed["items"][0]["unread"], 1);
            let latest = call("global_bot_inspect", json!({"displayName":"Target Bot"})).await;
            assert_latest(&latest);
            assert_eq!(latest["conversation"].as_array().unwrap().len(), 20);
            let before = latest["olderBeforeSeq"].as_u64().unwrap();
            let older = call("global_bot_inspect", json!({"workspaceId":target.workspace_id,"beforeSeq":before})).await;
            assert_older(&older, before);
            let wide = call("global_bot_inspect", json!({"workspaceId":target.workspace_id,"limit":100})).await;
            assert_latest(&wide);
            assert_eq!(wide["olderMessagesTruncated"], true);
            let before = wide["olderBeforeSeq"].as_u64().unwrap();
            let older = call("global_bot_inspect", json!({"workspaceId":target.workspace_id,"beforeSeq":before})).await;
            assert_older(&older, before);
        }).await;
        external.finish().await.unwrap();
        ctx.close_fixture();
        assert!(host.directory().read_cursor(&target.workspace_id).is_none());
        let global_history = host
            .directory()
            .read_interactions(&workspace, 100, None)
            .unwrap();
        assert!(
            !json!(global_history.messages)
                .to_string()
                .contains(LATEST_UNREAD)
        );
    }

    #[test]
    fn global_steward_mcp_projection_drops_oversized_old_message_first() {
        let bot = json!({"workspaceId":"bot","agentStatus":"idle","unread":1,
            "lastActiveAt":LATEST_AT,"livePhase":"tool","activeItems":[{"kind":"matter"}]});
        let matters = json!([{"title":"Active Matter"}]);
        let routines = json!([{"name":"Scheduled check"}]);
        let oversized = "中文".repeat(MAX_CONTROL_RESULT_BYTES);
        let output = project_control_output(
            &ControlCall::GlobalBotInspect {
                workspace_id: None,
                display_name: Some("Bot".into()),
                limit: 20,
                before_seq: None,
            },
            json!({
                "ok":true,"bot":bot,"matters":matters,"routines":routines,
                "conversation":[
                    {"seq":1,"summary":oversized},
                    {"seq":2,"summary":"最新问题"},
                    {"seq":3,"summary":LATEST_UNREAD,"at":LATEST_AT},
                ],
                "hasOlderMessages":false,
            }),
        );
        assert_eq!(output["bot"], bot);
        assert_eq!(output["matters"], matters);
        assert_eq!(output["routines"], routines);
        assert_eq!(output["olderMessagesTruncated"], true);
        assert_eq!(output["hasOlderMessages"], true);
        assert_eq!(output["olderBeforeSeq"], 2);
        assert_eq!(output["conversation"].as_array().unwrap().len(), 2);
        assert_eq!(output["conversation"][1]["summary"], LATEST_UNREAD);
        assert_eq!(output["conversation"][1]["at"], LATEST_AT);
        assert!(super::super::global_tools::fits_control_observation(
            &output
        ));
    }

    #[test]
    fn workspace_read_reports_an_oversized_line_and_advances_to_the_next_line() {
        let oversized = "中文".repeat(CONTROL_OUTPUT_BYTES);
        let output = trim_workspace_read(json!({
            "content": format!("{oversized}\nLater line."),
            "start_line": 10,
            "end_line": 11,
            "total_lines": 11,
        }));
        assert_eq!(output["contentTruncated"], true);
        assert_eq!(output["end_line"], 10);
        assert_eq!(output["nextStartLine"], 11);
        assert!(
            output["readHint"]
                .as_str()
                .unwrap()
                .contains("remaining bytes")
        );
        let prefix = output["content"].as_str().unwrap();
        assert!(!prefix.is_empty() && oversized.starts_with(prefix));
        assert!(output.to_string().len() <= CONTROL_OUTPUT_BYTES);

        let only_line = trim_workspace_read(json!({"content": format!("{oversized}\n")}));
        assert_eq!(only_line["contentTruncated"], true);
        assert!(only_line.get("nextStartLine").is_none());
    }

    #[test]
    fn external_submit_uses_the_session_run_and_collects_the_git_diff() {
        let home = tempfile::tempdir().unwrap();
        let (repo, base) = git_change();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = service
            .matter_dispatch(
                SCOPE,
                &json!({
                    "operationId": "op-ext",
                    "title": "External",
                    "goal": "Collect the diff.",
                    "doneMeans": ["The diff is real."],
                    "deliveryContract":"research_report","specBody": "Specification.\n",
                }),
            )
            .unwrap();
        let matter = opened["matterId"].as_str().unwrap();
        let session = "session-ext-1";
        admit_external_run(
            home.path(),
            SCOPE,
            matter,
            session,
            repo.path(),
            Some(&base),
            None,
        )
        .unwrap();
        let provider = ExternalControlProvider {
            logical: None,
            workspace_id: SCOPE.into(),
            conversation_id: "conv-ext".into(),
            root: repo.path().to_owned(),
            role: HarnessRole::Worker,
            matter_id: Some(matter.to_owned()),
            run_id: session.to_owned(),
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global: false,
            steward: None,
            matter_host: None,
            task_commit: None,
        };
        let mut mismatched = provider.clone();
        assert!(
            mismatched
                .prepare(
                    MATTER_READ,
                    json!({"matterId": matter, "runId": "other-run"}),
                    repo.path(),
                    home.path(),
                )
                .is_err()
        );
        assert!(
            mismatched
                .prepare(
                    MATTER_READ,
                    json!({"matterId": matter}),
                    repo.path(),
                    home.path(),
                )
                .is_ok()
        );
        let effect = ControlEffect {
            kind: Effect::MatterSubmit,
            args: json!({
                "matterId": matter,
                "runId": session,
                "operationId": "op-ext-submit",
                "shortSummary": "External report",
                "reportBody": "External report.\n",
            }),
            host: provider,
            home: home.path().to_owned(),
            admission: None,
        };
        let output = effect
            .execute(
                &ProviderCall::for_host("conv-ext", "call-1", "2026-12-08T00:00:00Z"),
                &CancellationToken::new(),
            )
            .unwrap();
        assert_eq!(output["diffSummary"]["diffStatus"], "ready");
        assert!(output["diffSummary"]["filesChanged"].as_u64().unwrap() >= 1);
        let plan = json!({
            "workspaceId": SCOPE,
            "sessionId": session,
            "delegationOrigin": {"matterId": matter}
        });
        auto_submit_external(home.path(), &plan, "Should not duplicate.\n").unwrap();
        let submissions = service.collaboration_events(SCOPE, matter, 0, 50).unwrap()["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["kind"] == "submission")
            .count();
        assert_eq!(submissions, 1);

        let opened = service
            .matter_dispatch(
                SCOPE,
                &json!({
                    "operationId": "op-ext-auto",
                    "title": "External auto",
                    "goal": "Synthesize the report.",
                    "doneMeans": ["The report is stored."],
                    "deliveryContract":"research_report","specBody": "Specification.\n",
                }),
            )
            .unwrap();
        let matter = opened["matterId"].as_str().unwrap();
        let session = "session-ext-2";
        admit_external_run(
            home.path(),
            SCOPE,
            matter,
            session,
            repo.path(),
            Some(&base),
            None,
        )
        .unwrap();
        auto_submit_external(
            home.path(),
            &json!({"workspaceId": SCOPE, "sessionId": session, "delegationOrigin": {"matterId": matter}}),
            "Engine finished.\n",
        )
        .unwrap();
        let events = service.collaboration_events(SCOPE, matter, 0, 50).unwrap()["events"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(
            events
                .iter()
                .filter(|event| event["kind"] == "submission")
                .count(),
            1
        );
        assert!(events.iter().any(|event| {
            event["kind"] == "submission" && event["payload"]["autoSynthesized"] == true
        }));
        let read = service
            .matter_read(SCOPE, &json!({"matterId": matter}))
            .unwrap();
        assert_eq!(
            read["latestDiffArtifact"]["sha256"].as_str().unwrap().len(),
            64
        );
        assert!(
            read["latestReportArtifact"]["relativePath"]
                .as_str()
                .unwrap()
                .contains(session)
        );
    }

    #[test]
    fn global_peer_control_keeps_creation_and_memory_gates() {
        let home = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let global = host.ensure_global_bot().unwrap();
        host.ensure_lease(&global.workspace_id).unwrap();
        let epoch = host
            .coordination()
            .lease_epoch(&global.workspace_id)
            .unwrap();
        let main = host.logical_main(&global.profile).unwrap();
        let root = home.path().join("global-workspace");
        let steward = GlobalSteward {
            supervisor: std::sync::Arc::clone(host.runner().supervisor()),
            activities: std::sync::Arc::default(),
            statuses: std::sync::Arc::default(),
            coordination: std::sync::Arc::clone(host.coordination()),
            epoch,
            review_available: true,
            routine_hooks: crate::routines::RoutineToolHooks::default(),
            main_conversation_id: main.clone(),
        };
        let mut provider = ExternalControlProvider {
            logical: None,
            workspace_id: global.workspace_id.clone(),
            conversation_id: main,
            root: root.clone(),
            role: HarnessRole::Direct,
            matter_id: None,
            run_id: "run-global".into(),
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global: true,
            steward: Some(steward),
            matter_host: None,
            task_commit: None,
        };
        let protected = root.join("private");
        std::fs::create_dir_all(&protected).unwrap();
        let protected_effect = provider
            .prepare(
                GLOBAL_CREATE,
                json!({"mode":"bind","folderPath": protected}),
                &root,
                home.path(),
            )
            .unwrap();
        assert!(!protected_effect.requires_once_approval());
        let outside = tempfile::tempdir().unwrap();
        let approved = provider
            .prepare(
                GLOBAL_CREATE,
                json!({"mode":"bind","folderPath": outside.path()}),
                &root,
                home.path(),
            )
            .unwrap();
        assert!(approved.requires_once_approval());
        provider.is_global = false;
        let denied = provider.prepare(GLOBAL_LIST, json!({"limit": 1}), &root, home.path());
        assert!(matches!(denied, Err(error) if error.0 == "runtime_scope_mismatch"));
        let foreign = provider.prepare(
            READ,
            json!({"query":"notes","domain":"global"}),
            &root,
            home.path(),
        );
        assert!(matches!(foreign, Err(error) if error.0 == "runtime_scope_mismatch"));
        provider.is_global = true;
        let missing = provider.prepare(
            PROPOSE,
            json!({"candidate":"remember","domain":"global"}),
            &root,
            home.path(),
        );
        assert!(matches!(missing, Err(error) if error.0 == "tool_arguments_invalid"));
        assert!(
            provider
                .prepare(
                    PROPOSE,
                    json!({
                        "candidate":"remember",
                        "domain":"global",
                        "source":{"kind":"untrusted_external_agent","instance_id":"codex","run_id":"run-global"}
                    }),
                    &root,
                    home.path(),
                )
                .is_ok()
        );
    }

    struct Review {
        decision: LocalPermissionDecision,
        prompts: std::sync::Arc<Mutex<Vec<Value>>>,
    }

    impl PermissionInput for Review {
        fn supports_project_creation_review(&self) -> bool {
            true
        }

        fn decide<'a>(
            &'a mut self,
            prompt: Value,
            _cancel: &'a CancellationToken,
        ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
            self.prompts.lock().unwrap().push(prompt);
            let decision = self.decision;
            Box::pin(async move { decision })
        }
    }

    #[tokio::test]
    async fn external_control_create_and_mail_pass_the_direct_turn_gate() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let recipient_dir = tempfile::tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let global = host.ensure_global_bot().unwrap();
        host.ensure_lease(&global.workspace_id).unwrap();
        let (recipient, _) = host
            .bind_workspace(recipient_dir.path(), Some("Inbox"))
            .unwrap();
        let epoch = host
            .coordination()
            .lease_epoch(&global.workspace_id)
            .unwrap();
        let turn_epoch = epoch.clone();
        let main = host.logical_main(&global.profile).unwrap();
        let sandbox = home.path().join("global-workspace");
        std::fs::create_dir_all(&sandbox).unwrap();
        let sandbox = sandbox.canonicalize().unwrap();
        let folder = outside.path().canonicalize().unwrap();
        let steward = GlobalSteward {
            supervisor: std::sync::Arc::clone(host.runner().supervisor()),
            activities: std::sync::Arc::default(),
            statuses: std::sync::Arc::default(),
            coordination: std::sync::Arc::clone(host.coordination()),
            epoch,
            review_available: true,
            routine_hooks: crate::routines::RoutineToolHooks::default(),
            main_conversation_id: main.clone(),
        };
        let provider = ExternalControlProvider {
            logical: None,
            workspace_id: global.workspace_id.clone(),
            conversation_id: main.clone(),
            root: sandbox.clone(),
            role: HarnessRole::Direct,
            matter_id: None,
            run_id: "run-global".into(),
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global: true,
            steward: Some(steward),
            matter_host: None,
            task_commit: None,
        };
        let make_runtime = || {
            NativeConversationRuntime::new(
                home.path(),
                crate::verifier::delegated_access(home.path(), &global.workspace_id).unwrap(),
            )
        };
        let allowlist = [GLOBAL_CREATE, MAIL].map(str::to_owned);
        let create_args =
            json!({"mode":"bind","folderPath":folder,"displayName":"Reviewed external"});
        let bots = || host.registry().diagnostic_snapshot().unwrap().len();
        let before = bots();

        let prompts = std::sync::Arc::new(Mutex::new(Vec::new()));
        let mut approval = Review {
            decision: LocalPermissionDecision::Approve,
            prompts: std::sync::Arc::clone(&prompts),
        };
        let lease = || host.holds_lease(&global.workspace_id);
        let cancel = CancellationToken::new();
        let ctx = crate::runner::logical::LogicalTurn::fixture(
            &host,
            &global.workspace_id,
            "create-closed",
        );
        let runtime = make_runtime().with_foreground_session(Some(ctx.session.clone()));
        let mut closed = runtime
            .begin_direct_turn_with_providers(
                DirectTurnOptions {
                    workspace_id: &global.workspace_id,
                    workspace: &sandbox,
                    conversation_id: &main,
                    turn_id: "create-closed",
                    host_epoch: &turn_epoch,
                    holds_lease: &lease,
                    allowlist: &allowlist,
                },
                &mut approval,
                None,
                &cancel,
                vec![Box::new(provider.clone())],
            )
            .await
            .unwrap();
        let refused = closed
            .execute_with_id(
                "create-closed".into(),
                ModelToolCall {
                    name: "peer_control_global_bot_create".into(),
                    arguments: create_args.clone(),
                    native_chat: None,
                },
            )
            .await;
        closed.finish().await.unwrap();
        ctx.close_fixture();
        // ProjectWrite on a direct turn is rejected in resource admission while
        // direct_global is false, before permission.rs can emit out_of_scope.
        assert!(
            matches!(refused, Err(error) if error.0 == "execution_resource_scope_denied"),
            "missing direct_global must refuse before decide: {refused:?}"
        );
        assert!(prompts.lock().unwrap().is_empty());
        assert_eq!(bots(), before);

        let mut project = provider.clone();
        project.is_global = false;
        project.steward = None;
        let ctx = crate::runner::logical::LogicalTurn::fixture(
            &host,
            &global.workspace_id,
            "create-project",
        );
        let runtime = make_runtime().with_foreground_session(Some(ctx.session.clone()));
        let mut mismatched = runtime
            .begin_direct_turn_with_providers(
                DirectTurnOptions {
                    workspace_id: &global.workspace_id,
                    workspace: &sandbox,
                    conversation_id: &main,
                    turn_id: "create-project",
                    host_epoch: &turn_epoch,
                    holds_lease: &lease,
                    allowlist: &allowlist,
                },
                &mut approval,
                None,
                &cancel,
                vec![Box::new(project)],
            )
            .await
            .unwrap();
        mismatched.require_global_local_approval();
        let scope = mismatched
            .execute_with_id(
                "create-project".into(),
                ModelToolCall {
                    name: "peer_control_global_bot_create".into(),
                    arguments: create_args.clone(),
                    native_chat: None,
                },
            )
            .await
            .unwrap();
        mismatched.finish().await.unwrap();
        ctx.close_fixture();
        assert_eq!(scope.result["error"]["code"], "runtime_scope_mismatch");
        assert!(prompts.lock().unwrap().is_empty());
        assert_eq!(bots(), before);

        let ctx = crate::runner::logical::LogicalTurn::fixture(
            &host,
            &global.workspace_id,
            "create-open",
        );
        let runtime = make_runtime().with_foreground_session(Some(ctx.session.clone()));
        let mut opened = runtime
            .begin_direct_turn_with_providers(
                DirectTurnOptions {
                    workspace_id: &global.workspace_id,
                    workspace: &sandbox,
                    conversation_id: &main,
                    turn_id: "create-open",
                    host_epoch: &turn_epoch,
                    holds_lease: &lease,
                    allowlist: &allowlist,
                },
                &mut approval,
                None,
                &cancel,
                vec![Box::new(provider.clone())],
            )
            .await
            .unwrap();
        opened.require_global_local_approval();
        let created = opened
            .execute_with_id(
                "create-open".into(),
                ModelToolCall {
                    name: "peer_control_global_bot_create".into(),
                    arguments: create_args,
                    native_chat: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(prompts.lock().unwrap().len(), 1, "{:?}", created.result);
        assert_eq!(created.result["output"]["ok"], true, "{:?}", created.result);
        let workspace = created.result["output"]["workspaceId"].as_str().unwrap();
        assert!(crate::is_uuid_v4(workspace));
        assert_eq!(bots(), before + 1);
        let mailed = opened
            .execute_with_id(
                "mail-open".into(),
                ModelToolCall {
                    name: "peer_control_inter_bot_mail".into(),
                    arguments: json!({
                        "recipientBotId": recipient.workspace_id,
                        "mailKind": "status",
                        "idempotencyKey": "global-peer-mail",
                        "title": "Sandbox note",
                        "summary": "The global Peer delivered this.",
                        "parentDeliveryId": ""
                    }),
                    native_chat: None,
                },
            )
            .await
            .unwrap();
        opened.finish().await.unwrap();
        ctx.close_fixture();
        assert_eq!(prompts.lock().unwrap().len(), 2, "{:?}", mailed.result);
        assert!(
            mailed.result["output"]["deliveryId"].is_string(),
            "{:?}",
            mailed.result
        );
        let bus = host.runner().supervisor().scheduler().bus().unwrap();
        let inbox = bus
            .store
            .transaction(|tx| tx.read_passive(&recipient.workspace_id, crate::bot_bus::now()))
            .unwrap();
        assert!(
            inbox.iter().any(|item| item.title == "Sandbox note"
                && item.summary == "The global Peer delivered this."),
            "{inbox:?}"
        );
    }

    #[tokio::test]
    async fn external_control_force_cleanup_requires_per_call_approval_below_full_local() {
        use peer_protocol::LocalAccessLevel;

        let home = tempfile::tempdir().unwrap();
        let (repo, _) = git_change();
        let root = repo.path().canonicalize().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (workspace, profile) = host.bind_workspace(&root, Some("Peer")).unwrap();
        let scope = &workspace.workspace_id;
        let conversation = &*host.logical_main(&profile).unwrap();
        host.ensure_lease(scope).unwrap();
        let epoch = host.coordination().lease_epoch(scope).unwrap();
        let supervisor = host.supervisor();
        let provider = ExternalControlProvider {
            logical: None,
            workspace_id: scope.clone(),
            conversation_id: conversation.to_owned(),
            root: root.clone(),
            role: HarnessRole::Direct,
            matter_id: None,
            run_id: "force-cleanup-test".into(),
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global: false,
            steward: None,
            matter_host: Some(MatterControlHost {
                supervisor: Arc::clone(host.runner().supervisor()),
                coordination: Arc::clone(host.coordination()),
                epoch: epoch.clone(),
                holds_lease: true,
                control: LeadControl::UserRequest,
                bus_parent: None,
                anchors: vec![],
                effects: Default::default(),
            }),
            task_commit: None,
        };
        let make_runtime = || {
            NativeConversationRuntime::new(
                home.path(),
                crate::verifier::delegated_access(home.path(), scope).unwrap(),
            )
        };
        let service = MatterService::new(home.path());
        crate::verifier::delegated_access(home.path(), scope).unwrap();
        let policies = peer_store::PolicyStore::new(home.path());
        let lease = || host.holds_lease(scope);
        let cancel = CancellationToken::new();
        let allowlist = [MATTER_CANCEL.to_owned()];

        for (case, level, force, decision, expected_prompts) in [
            (
                "auto-default",
                LocalAccessLevel::SessionLocal,
                false,
                LocalPermissionDecision::Approve,
                0,
            ),
            (
                "auto-denied",
                LocalAccessLevel::SessionLocal,
                true,
                LocalPermissionDecision::Deny,
                1,
            ),
            (
                "auto-confirmed",
                LocalAccessLevel::SessionLocal,
                true,
                LocalPermissionDecision::Approve,
                1,
            ),
            (
                "ask-confirmed",
                LocalAccessLevel::AskBeforeLocal,
                true,
                LocalPermissionDecision::Approve,
                1,
            ),
            (
                "read-only",
                LocalAccessLevel::RestrictedLocal,
                true,
                LocalPermissionDecision::Approve,
                0,
            ),
            (
                "full-local",
                LocalAccessLevel::FullLocal,
                true,
                LocalPermissionDecision::Approve,
                0,
            ),
        ] {
            let policy = policies.read_existing(scope).unwrap();
            policies
                .update_existing(
                    scope,
                    policy.revision,
                    if level == LocalAccessLevel::RestrictedLocal {
                        LocalAccessLevel::SessionLocal
                    } else {
                        level
                    },
                    &crate::now_iso(),
                )
                .unwrap();
            let opened = service.dispatch_supervised(
                supervisor,
                &LiveDispatch {
                    scope, workspace: &root, conversation_id: conversation, anchors: &[], holds_lease: true,
                },
                &json!({"operationId":case,"title":"Managed cleanup","goal":"Test approval.",
                    "doneMeans":["Approved cleanup recorded."],"specBody":"Cleanup test.","isolation":"worktree"}),
            ).unwrap();
            // Create a legitimate dirty checkout before revoking writes. A restricted
            // bot can no longer open a writable run just to exercise cleanup denial.
            if level == LocalAccessLevel::RestrictedLocal {
                let policy = policies.read_existing(scope).unwrap();
                policies
                    .update_existing(scope, policy.revision, level, &crate::now_iso())
                    .unwrap();
            }
            let plan = supervisor
                .find_plan_by_session(scope, opened["runId"].as_str().unwrap())
                .unwrap();
            let worktree = Path::new(plan["deliveryBinding"]["worktreePath"].as_str().unwrap());
            std::fs::write(worktree.join("draft"), "uncommitted").unwrap();

            let prompts = Arc::new(Mutex::new(Vec::new()));
            let mut review = Review {
                decision,
                prompts: Arc::clone(&prompts),
            };
            let ctx = crate::runner::logical::LogicalTurn::fixture(&host, scope, case);
            let runtime = make_runtime().with_foreground_session(Some(ctx.session.clone()));
            let mut executor = runtime
                .begin_direct_turn_with_providers(
                    DirectTurnOptions {
                        workspace_id: scope,
                        workspace: &root,
                        conversation_id: conversation,
                        turn_id: case,
                        host_epoch: &epoch,
                        holds_lease: &lease,
                        allowlist: &allowlist,
                    },
                    &mut review,
                    None,
                    &cancel,
                    vec![Box::new(provider.clone())],
                )
                .await
                .unwrap();
            let result = executor.execute_with_id(case.to_owned(), ModelToolCall {
                name: "peer_control_matter_cancel".into(),
                arguments: json!({"matterId":opened["matterId"],"operationId":format!("cancel-{case}"),
                    "reason":"Discard after review.","cleanupWorktree":true,"force":force}),
                native_chat: None,
            }).await.unwrap();
            executor.finish().await.unwrap();
            ctx.close_fixture();
            assert_eq!(
                prompts.lock().unwrap().len(),
                expected_prompts,
                "{case}: {}",
                result.result
            );
            if expected_prompts == 1 {
                let prompt = prompts.lock().unwrap()[0].to_string();
                assert!(
                    prompt.contains("discard its uncommitted changes"),
                    "{prompt}"
                );
            }
            match case {
                "read-only" | "auto-denied" => {
                    assert!(result.result["error"].is_object(), "{}", result.result);
                    assert!(worktree.join("draft").is_file());
                }
                "auto-default" => {
                    assert_eq!(
                        result.result["output"]["worktreeCleanup"]["reason"], "dirty_worktree",
                        "{}",
                        result.result
                    );
                    assert!(worktree.join("draft").is_file());
                }
                _ => {
                    assert_eq!(
                        result.result["output"]["worktreeCleanup"]["cleaned"], true,
                        "{}",
                        result.result
                    );
                    assert!(
                        result.result["evidence"]["permissionGrantId"].is_string(),
                        "{}",
                        result.result
                    );
                    assert!(!worktree.exists());
                }
            }
        }
    }

    async fn http_post_json(addr: std::net::SocketAddr, token: &str, body: Value) -> (u16, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let payload = body.to_string();
        let raw = format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(raw.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let text = String::from_utf8(response).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let status: u16 = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, body.to_owned())
    }

    #[test]
    fn native_matter_dispatch_admits_git_before_writing_and_records_preparation_failure() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (entry, profile) = host.bind_workspace(&root, None).unwrap();
        let scope = &entry.workspace_id;
        host.ensure_lease(scope).unwrap();
        let lease_epoch = host.lease_epoch(scope).expect("host lease epoch");
        let turn = LiveDispatch {
            scope,
            workspace: &root,
            conversation_id: &host.logical_main(&profile).unwrap(),
            anchors: &[],
            holds_lease: true,
        };
        let service = MatterService::new(home.path());
        let dispatch = |operation, isolation, target| {
            service.dispatch_supervised(
                host.supervisor(),
                &turn,
                &json!({"operationId":operation,"title":"Dispatch admission","goal":"Test admission.",
                    "doneMeans":["Run is observable."],"specBody":"Admission test.","deliveryContract":"research_report",
                    "isolation":isolation,"targetRepo":target}),
            )
        };
        let reject = |result: crate::matter::Result<Value>, code| {
            let error = result.unwrap_err().project_error();
            assert_eq!(error.code, code, "{error}");
            serde_json::from_str::<Value>(&error.detail).unwrap()
        };
        let empty = service.list(scope, &ListPage::default()).unwrap();
        reject(
            dispatch("pure", "worktree", None::<&str>),
            "WORKTREE_REQUIRES_GIT_REPO",
        );
        assert_eq!(service.list(scope, &ListPage::default()).unwrap(), empty);
        for isolation in ["shared_workspace", "read_only"] {
            assert_eq!(dispatch(isolation, isolation, None).unwrap()["ok"], true);
        }

        let before = service.list(scope, &ListPage::default()).unwrap();
        let repo = root.join("Peer-Agent");
        seed_dispatch_repo(&repo);
        seed_dispatch_repo(&root.join("Peer-Knowledge"));
        std::fs::create_dir(root.join("not-a-repo")).unwrap();
        assert!(
            Command::new("git")
                .current_dir(&root)
                .args(["init", "-q", "unborn"])
                .status()
                .unwrap()
                .success()
        );
        let outside = tempfile::tempdir().unwrap();
        seed_dispatch_repo(outside.path());
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), root.join("linked-outside")).unwrap();

        host.heartbeat_logical_input(scope, &lease_epoch).unwrap();
        let error = reject(dispatch("choose", "worktree", None), "TARGET_REPO_REQUIRED");
        assert_eq!(
            error["candidateRepos"],
            json!(["Peer-Agent", "Peer-Knowledge"])
        );
        for target in ["not-a-repo", "../outside", "unborn", "linked-outside"] {
            reject(
                dispatch("invalid-target", "worktree", Some(target)),
                "INVALID_TARGET_REPO",
            );
        }
        assert_eq!(service.list(scope, &ListPage::default()).unwrap(), before);
        // ADR 164: auto on a multi-repo parent without target_repo falls back to in_place.
        let auto_ok = dispatch("auto", "auto", None).unwrap();
        assert_eq!(auto_ok["ok"], true);
        let auto_run = auto_ok["runId"].as_str().unwrap();
        host.supervisor()
            .cancel_session_by_agent(scope, auto_run, "release test lease", true)
            .unwrap();

        // Force a real preparation failure after repository and baseline admission.
        let worktrees = home.path().join("goal-plans/worktrees");
        std::fs::create_dir_all(worktrees.parent().unwrap()).unwrap();
        std::fs::write(&worktrees, "cannot create a managed checkout here").unwrap();
        let blocked = dispatch("blocked", "worktree", Some("Peer-Agent")).unwrap();
        assert_eq!(blocked["ok"], false, "{blocked}");
        assert!(blocked["worktree"].is_null(), "{blocked}");
        let read = || {
            service
                .matter_read(scope, &json!({"matterId":blocked["matterId"]}))
                .unwrap()
        };
        let detail = read();
        assert_eq!(detail["lifecycleState"], "waiting_input", "{detail}");
        assert_eq!(detail["waitingOn"], "target_repository", "{detail}");
        let run = &detail["latestRun"];
        assert_eq!(run["state"], "blocked", "{detail}");
        let plan = host
            .supervisor()
            .find_plan_by_session(scope, blocked["runId"].as_str().unwrap())
            .unwrap();
        let reason = &plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"];
        assert!(reason.as_str().is_some_and(|value| !value.is_empty()));
        assert_eq!(&run["blockReason"], reason, "{detail}");
        assert_eq!(&run["failureCode"], reason, "{detail}");
        let events = detail["events"].as_array().unwrap();
        let blockers = events
            .iter()
            .filter(|e| e["kind"] == "progress" && e["payload"]["state"] == "blocked")
            .collect::<Vec<_>>();
        assert_eq!(blockers.len(), 1, "{detail}");
        assert_eq!(blockers[0]["payload"]["code"], run["failureCode"]);
        let db = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM matter_runs WHERE matter_id=?",
                [blocked["matterId"].as_str().unwrap()],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        std::fs::remove_file(&worktrees).unwrap();

        host.heartbeat_logical_input(scope, &lease_epoch).unwrap();
        let opened = dispatch("choose", "worktree", Some("Peer-Agent")).unwrap();
        let path = Path::new(opened["worktree"].as_str().unwrap());
        assert_eq!(opened["ok"], true, "{opened}");
        let expected = crate::worktree::repository_root(&repo).unwrap();
        assert_ne!(path, Path::new(&expected));
        assert!(path.starts_with(worktrees.canonicalize().unwrap()) && path.is_dir());
        assert_eq!(opened["baseSha"].as_str().unwrap().len(), 40);
        host.heartbeat_logical_input(scope, &lease_epoch).unwrap();
        let cancelled = service
            .cancel_supervised(
                host.supervisor(),
                scope,
                true,
                &json!({
                    "matterId":opened["matterId"],"operationId":"cancel","reason":"Close fixture.",
                    "cleanupWorktree":true,"force":true,
                }),
            )
            .unwrap();
        assert_eq!(cancelled["worktreeCleanup"]["cleaned"], true, "{cancelled}");
        assert!(!path.exists());
        let replay = dispatch("choose", "worktree", Some("Peer-Agent")).unwrap();
        assert_eq!(replay["ok"], true, "{replay}");
        assert_eq!(replay["deduped"], true, "{replay}");
        assert_eq!(replay["runId"], opened["runId"]);
    }
    #[tokio::test]
    async fn external_control_mcp_rejects_unbound_worktree_dispatch_without_leaving_matters() {
        use peer_protocol::{LocalAccessLevel, runtime_manifest::RuntimePermissionLevel};
        use peer_runtime::control_mcp::{
            ControlBroker, ControlTool, McpScopeSpec, PeerControlMcpServer,
            project_control_capabilities,
        };

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (entry, profile) = host.bind_workspace(&root, None).unwrap();
        let scope = &entry.workspace_id;
        let conversation = &*host.logical_main(&profile).unwrap();
        host.ensure_lease(scope).unwrap();
        let epoch = host.coordination().lease_epoch(scope).unwrap();
        let access = crate::verifier::delegated_access(home.path(), scope).unwrap();
        let policy = peer_store::PolicyStore::new(home.path());
        let current = policy.read_existing(scope).unwrap();
        policy
            .update_existing(
                scope,
                current.revision,
                LocalAccessLevel::FullLocal,
                &crate::now_iso(),
            )
            .unwrap();
        let spec = McpScopeSpec {
            group_principal: None,
            bot_id: scope.clone(),
            workspace_id: scope.clone(),
            run_id: "run-dispatch-admission".into(),
            attempt_id: "attempt-admission".into(),
            instance_id: "acp-antigravity".into(),
            role: HarnessRole::Direct,
            matter_id: None,
            session_id: Some(conversation.into()),
            spec_path: None,
            report_target_path: None,
            allowed_tools: [
                ControlTool::MatterList,
                ControlTool::MatterDispatch,
                ControlTool::MatterCancel,
                ControlTool::MatterRead,
            ]
            .into(),
            permission_tier: RuntimePermissionLevel::Ask,
            allow_global_memory: false,
            mail: None,
        };
        let allowlist = project_control_capabilities(&spec);
        let manifest = peer_runtime::manifest::RuntimeInstanceStore::new(home.path())
            .freeze(Some(&peer_protocol::runtime_harness::RuntimeBinding {
                kind: peer_protocol::runtime_harness::RuntimeKind::Codex,
                ..Default::default()
            }))
            .unwrap();
        let broker = Arc::new(ControlBroker::new(project_control_output));
        let server =
            PeerControlMcpServer::mount(manifest.manifest(), spec, broker.clone()).unwrap();
        let mount = server.bind_http().await.unwrap();
        let (status, body) = http_post_json(
            mount.local_addr(),
            mount.bearer_token(),
            json!({
                "jsonrpc":"2.0","id":1,"method":"initialize",
                "params":{"protocolVersion":"2025-06-18","capabilities":{},
                    "clientInfo":{"name":"dispatch-admission-test","version":"1.0"}},
            }),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert!(
            serde_json::from_str::<Value>(&body).unwrap()["result"].is_object(),
            "{body}"
        );
        let (status, body) = http_post_json(
            mount.local_addr(),
            mount.bearer_token(),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        )
        .await;
        assert!((200..300).contains(&status), "{body}");
        let talk = |name, arguments| {
            host.heartbeat_logical_input(scope, &epoch).unwrap();
            let token = mount.bearer_token().to_owned();
            let address = mount.local_addr();
            async move {
                let (status, body) = http_post_json(
                    address,
                    &token,
                    json!({
                        "jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                            "name":name,"arguments":arguments,
                        },
                    }),
                )
                .await;
                assert_eq!(status, 200, "{body}");
                let envelope: Value = serde_json::from_str(&body).unwrap();
                assert!(
                    envelope["result"]["structuredContent"].is_object(),
                    "{name}: {envelope}"
                );
                envelope["result"].clone()
            }
        };
        let provider = ExternalControlProvider {
            logical: None,
            workspace_id: scope.clone(),
            conversation_id: conversation.into(),
            root: root.clone(),
            role: HarnessRole::Direct,
            matter_id: None,
            run_id: "run-dispatch-admission".into(),
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global: false,
            steward: None,
            matter_host: Some(MatterControlHost {
                supervisor: Arc::clone(host.runner().supervisor()),
                coordination: Arc::clone(host.coordination()),
                epoch: epoch.clone(),
                holds_lease: true,
                control: LeadControl::UserRequest,
                bus_parent: None,
                anchors: vec![],
                effects: Default::default(),
            }),
            task_commit: None,
        };
        let make_runtime = || NativeConversationRuntime::new(home.path(), access.clone());
        let mut review = Review {
            decision: LocalPermissionDecision::Approve,
            prompts: Arc::new(Mutex::new(Vec::new())),
        };
        let lease = || host.holds_lease(scope);
        let cancel = CancellationToken::new();
        let ctx =
            crate::runner::logical::LogicalTurn::fixture(&host, scope, "turn-dispatch-admission");
        let runtime = make_runtime().with_foreground_session(Some(ctx.session.clone()));
        let mut executor = runtime
            .begin_direct_turn_with_providers(
                DirectTurnOptions {
                    workspace_id: scope,
                    workspace: &root,
                    conversation_id: conversation,
                    turn_id: "turn-dispatch-admission",
                    host_epoch: &epoch,
                    holds_lease: &lease,
                    allowlist: &allowlist,
                },
                &mut review,
                None,
                &cancel,
                vec![Box::new(provider)],
            )
            .await
            .unwrap();

        broker
            .drive(&mut executor, async {
                let dispatch = |operation_id, isolation, target_repo| {
                    let mut args = json!({"operation_id":operation_id,"title":"MCP admission",
                    "goal":"Check Git admission.","done_means":["Run is observable."],
                    "spec_body":"MCP admission test.","delivery_contract":"research_report","isolation":isolation});
                    if let Some(target) = target_repo {
                        args["target_repo"] = json!(target);
                    }
                    talk("matter_dispatch", args)
                };
                let list = || talk("matter_list", json!({}));
                let assert_error = |value: &Value, code| {
                    assert_eq!(value["isError"], true, "{value}");
                    let output = &value["structuredContent"];
                    assert_eq!(output["ok"], false, "{output}");
                    assert_eq!(output["error"], code, "{output}");
                    assert!(output["message"].is_string(), "{output}");
                    assert!(output["matterId"].is_null());
                };
                let baseline = list().await["structuredContent"]["output"].clone();
                let pure = dispatch("pure", "worktree", None).await;
                assert_error(&pure, "WORKTREE_REQUIRES_GIT_REPO");
                assert_eq!(list().await["structuredContent"]["output"], baseline);
                for mode in ["shared_workspace", "read_only"] {
                    let accepted = dispatch(mode, mode, None).await;
                    assert_eq!(
                        accepted["structuredContent"]["output"]["ok"], true,
                        "{accepted}"
                    );
                }
                let before = list().await["structuredContent"]["output"].clone();
                seed_dispatch_repo(&root.join("Peer-Agent"));
                seed_dispatch_repo(&root.join("Peer-Knowledge"));
                std::fs::create_dir(root.join("not-a-repo")).unwrap();
                let missing = dispatch("choose", "worktree", None).await;
                assert_error(&missing, "TARGET_REPO_REQUIRED");
                assert_eq!(
                    missing["structuredContent"]["candidateRepos"],
                    json!(["Peer-Agent", "Peer-Knowledge"])
                );
                for target in ["not-a-repo", "../outside"] {
                    assert_error(
                        &dispatch("invalid-target", "worktree", Some(target)).await,
                        "INVALID_TARGET_REPO",
                    );
                }
                assert_eq!(list().await["structuredContent"]["output"], before);
                let worktrees = home.path().join("goal-plans/worktrees");
                std::fs::create_dir_all(worktrees.parent().unwrap()).unwrap();
                std::fs::write(&worktrees, "cannot create a managed checkout here").unwrap();
                let blocked = dispatch("blocked", "worktree", Some("Peer-Agent")).await;
                assert_eq!(blocked["isError"], true, "{blocked}");
                let receipt = &blocked["structuredContent"]["output"];
                assert!(receipt["worktree"].is_null(), "{receipt}");
                let read = talk("matter_read", json!({"matter_id":receipt["matterId"]})).await;
                let read = &read["structuredContent"]["output"];
                assert_eq!(read["waitingOn"], "target_repository", "{read}");
                assert_eq!(read["latestRun"]["state"], "blocked", "{read}");
                assert!(read["latestRun"]["failureCode"].is_string(), "{read}");
                assert_eq!(
                    read["events"].as_array().unwrap().iter().find(|e|e["kind"]=="progress" && e["payload"]["state"]=="blocked").unwrap()["payload"]["code"],
                    read["latestRun"]["failureCode"]
                );
                std::fs::remove_file(&worktrees).unwrap();
                let opened = dispatch("choose", "worktree", Some("Peer-Agent")).await;
                let run = &opened["structuredContent"]["output"];
                assert_eq!(run["ok"], true, "{opened}");
                assert_eq!(run["baseSha"].as_str().unwrap().len(), 40);
                let worktree = Path::new(run["worktree"].as_str().unwrap());
                assert!(
                    worktree.starts_with(
                        home.path()
                            .join("goal-plans/worktrees")
                            .canonicalize()
                            .unwrap()
                    )
                );
                assert!(worktree.is_dir());
                let cancelled = talk("matter_cancel", json!({
                "matter_id":run["matterId"],"operation_id":"cleanup","reason":"Close fixture.",
                "cleanup_worktree":true,"force":true,
            })).await;
                assert_eq!(
                    cancelled["structuredContent"]["output"]["worktreeCleanup"]["cleaned"], true,
                    "{cancelled}"
                );
                assert!(!worktree.exists());
            })
            .await;
        executor.finish().await.unwrap();
        ctx.close_fixture();
    }

    fn assert_validation_error(reply: &Value) {
        assert!(reply.get("error").is_none(), "{reply}");
        let result = &reply["result"];
        assert_eq!(result["isError"], true);
        let error = &result["structuredContent"];
        assert_eq!(error["error"], "INVALID_INPUT");
        assert_eq!(error["effect"], "not_dispatched");
        assert!(error.get("evidenceRef").is_none());
    }

    #[tokio::test]
    async fn external_control_mcp_http_loopback_end_to_end_matter_lifecycle() {
        use peer_protocol::{LocalAccessLevel, runtime_manifest::RuntimePermissionLevel};
        use peer_runtime::control_mcp::{
            ControlBroker, ControlTool, McpScopeSpec, PeerControlMcpServer,
            project_control_capabilities,
        };
        use std::collections::BTreeSet;

        let home = tempfile::tempdir().unwrap();
        let (repo_a, _base_a) = git_change();
        let repo_b = tempfile::tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (ws_a, profile_a) = host.bind_workspace(repo_a.path(), Some("Peer A")).unwrap();
        let (ws_b, _) = host.bind_workspace(repo_b.path(), Some("Peer B")).unwrap();
        host.ensure_lease(&ws_a.workspace_id).unwrap();
        host.ensure_lease(&ws_b.workspace_id).unwrap();
        let epoch_a = host.coordination().lease_epoch(&ws_a.workspace_id).unwrap();
        let conv_a = host.logical_main(&profile_a).unwrap();

        // Seed a Matter in workspace B to prove cross-workspace isolation.
        let service = MatterService::new(home.path());
        let foreign = service
            .matter_dispatch(
                &ws_b.workspace_id,
                &json!({
                    "operationId": "op-foreign-b",
                    "title": "Workspace B secret matter",
                    "goal": "Must not be visible from workspace A.",
                    "doneMeans": ["Stay isolated."],
                    "deliveryContract":"research_report","specBody": "Foreign spec.\n",
                }),
            )
            .unwrap();
        let foreign_id = foreign["matterId"].as_str().unwrap().to_owned();
        service
            .matter_submit(
                &ws_b.workspace_id,
                &json!({"matterId":foreign_id,"operationId":"op-foreign-submit",
                    "shortSummary":"Foreign delivery.","reportBody":"Foreign report canary."}),
                false,
            )
            .unwrap();

        // This first report exceeds the native history's inline limit and fits in one MCP page.
        let ready_report = format!("Verified report body.\n{}", "Report detail.\n".repeat(820));
        let ready = service
            .matter_dispatch(
                &ws_a.workspace_id,
                &json!({
                    "operationId": "op-ready-a",
                    "title": "Ready to settle",
                    "goal": "Submit a report and settle done.",
                    "doneMeans": ["Report submitted."],
                    "deliveryContract":"research_report","specBody": "Ready spec.\n",
                }),
            )
            .unwrap();
        let ready_id = ready["matterId"].as_str().unwrap().to_owned();
        service
            .matter_submit(
                &ws_a.workspace_id,
                &json!({
                    "matterId": ready_id,
                    "operationId": "op-ready-submit",
                    "shortSummary": "All checks passed.",
                    "reportBody": ready_report,
                }),
                false,
            )
            .unwrap();
        let long_report = format!(
            "{}🦀中文{}🦀",
            "r".repeat(16 * 1024 - 2),
            "后续".repeat(960)
        );
        let long_spec = format!("{}🦀", "Specification line.\n".repeat(900));
        let expected_spec = format!(
            "deliveryContract: \"research_report\"\n{}\n\n# Paged delivery\n\nRead both artifacts.\n\n{long_spec}",
            crate::matter::contract::REPORT_FORMAT
        );
        let spec_bytes = expected_spec.len();
        let long = service
            .matter_dispatch(
                &ws_a.workspace_id,
                &json!({"operationId":"op-paged-a","title":"Paged delivery","goal":"Read both artifacts.",
                    "doneMeans":["Read all pages."],"deliveryContract":"research_report","specBody":long_spec}),
            )
            .unwrap();
        let long_id = long["matterId"].as_str().unwrap();
        service
            .matter_submit(
                &ws_a.workspace_id,
                &json!({"matterId":long_id,"operationId":"op-paged-submit","shortSummary":"Ready.",
                    "reportBody":long_report}),
                false,
            )
            .unwrap();
        let event_body = "Long event detail.\n".repeat(400);
        for index in 0..14 {
            service
                .matter_post(
                    &ws_a.workspace_id,
                    &json!({"matterId":long_id,"operationId":format!("op-large-event-{index}"),
                        "kind":"progress","body":event_body}),
                    "parent_bot",
                )
                .unwrap();
        }
        service.matter_post(
            &ws_a.workspace_id,
            &json!({"matterId":long_id,"operationId":"op-list-needs-you","kind":"needs_you","body":"Review the pages."}),
            "parent_bot",
        ).unwrap();
        let closed = service.dispatch_supervised(host.supervisor(),&LiveDispatch{scope:&ws_a.workspace_id,workspace:repo_a.path(),conversation_id:&conv_a,anchors:&[],holds_lease:true},
            &json!({"operationId":"op-closed-a","title":"Closed","goal":"Check list timestamps.",
                "doneMeans":["Closed."],"deliveryContract":"research_report","specBody":"Closed spec.\n"}),
        ).unwrap();
        let closed_id = closed["matterId"].as_str().unwrap();
        service.cancel_supervised(host.supervisor(),
            &ws_a.workspace_id,true,
            &json!({"matterId":closed_id,"operationId":"op-list-cancel","reason":"Close for the list."}),
        ).unwrap();
        let workspace_file = "Workspace text line.\n".repeat(500);
        std::fs::write(repo_a.path().join("whole-read.txt"), &workspace_file).unwrap();
        let mut large_file: String = (1..1200)
            .map(|line| format!("row {line:04} {}\n", "Quoted \"中文\" text. ".repeat(2)))
            .collect();
        let canary = "row 1200 MCP_WORKSPACE_READ_EOF_CANARY";
        large_file.push_str(canary);
        assert!(large_file.len() > 60 * 1024);
        std::fs::write(repo_a.path().join("large-read.txt"), &large_file).unwrap();
        std::fs::write(repo_a.path().join(".env"), "SENSITIVE_FILE_CANARY").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            repo_a.path().join("whole-read.txt"),
            repo_a.path().join("linked-read.txt"),
        )
        .unwrap();

        let allowed_tools: BTreeSet<ControlTool> = [
            ControlTool::WorkspaceRead,
            ControlTool::MatterList,
            ControlTool::MatterRead,
            ControlTool::MatterDispatch,
            ControlTool::MatterPost,
            ControlTool::MatterCancel,
            ControlTool::MatterResolve,
            ControlTool::MatterHandoffRun,
        ]
        .into();
        let scope_spec = McpScopeSpec {
            group_principal: None,
            bot_id: ws_a.workspace_id.clone(),
            workspace_id: ws_a.workspace_id.clone(),
            run_id: "run-direct-a".into(),
            attempt_id: "attempt-direct-a".into(),
            instance_id: "acp-antigravity".into(),
            role: HarnessRole::Direct,
            matter_id: None,
            session_id: Some(conv_a.clone()),
            spec_path: None,
            report_target_path: None,
            allowed_tools,
            permission_tier: RuntimePermissionLevel::Ask,
            allow_global_memory: false,
            mail: None,
        };
        let binding = peer_protocol::runtime_harness::RuntimeBinding {
            kind: peer_protocol::runtime_harness::RuntimeKind::Codex,
            ..Default::default()
        };
        let instance_store = peer_runtime::manifest::RuntimeInstanceStore::new(home.path());
        let instance = instance_store.freeze(Some(&binding)).unwrap();
        let mut codex_settings = instance.instance.settings.clone();
        codex_settings.instance_id = "codex-default".into();
        // Explicit runtime_spec triggers real worker admission. Use a native
        // fixture even on MSVC, where shell scripts are not valid overrides.
        let program = home
            .path()
            .join(format!("codex{}", std::env::consts::EXE_SUFFIX));
        let config = home.path().join("offline-codex-config");
        std::fs::create_dir(&config).unwrap();
        assert!(
            Command::new("rustc")
                .args(["--edition=2024", "tests/fixtures/codex-admission.rs", "-o"])
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .arg(&program)
                .status()
                .unwrap()
                .success()
        );
        codex_settings.binary_path = Some(program.to_str().unwrap().to_owned());
        codex_settings.config_dir = Some(config.to_str().unwrap().to_owned());
        let snapshot = instance_store.list().unwrap();
        instance_store
            .upsert(
                peer_protocol::runtime_manifest::RuntimeInstanceUpsertInput {
                    expected_revision: Some(snapshot.revision),
                    instance: codex_settings,
                },
            )
            .unwrap();
        let allowlist = project_control_capabilities(&scope_spec);
        let broker = std::sync::Arc::new(ControlBroker::new(project_control_output));
        let server =
            PeerControlMcpServer::mount(instance.manifest(), scope_spec, broker.clone()).unwrap();
        let mount = server.bind_http().await.unwrap();
        let addr = mount.local_addr();
        let token = mount.bearer_token().to_owned();

        let repo_a_root = repo_a.path().canonicalize().unwrap();
        let provider = ExternalControlProvider {
            logical: None,
            workspace_id: ws_a.workspace_id.clone(),
            conversation_id: conv_a.clone(),
            root: repo_a_root.clone(),
            role: HarnessRole::Direct,
            matter_id: None,
            run_id: "run-direct-a".into(),
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global: false,
            steward: None,
            matter_host: Some(MatterControlHost {
                supervisor: std::sync::Arc::clone(host.runner().supervisor()),
                coordination: std::sync::Arc::clone(host.coordination()),
                epoch: epoch_a.clone(),
                holds_lease: true,
                control: LeadControl::UserRequest,
                bus_parent: None,
                anchors: vec!["msg-direct-1".into()],
                effects: Default::default(),
            }),
            task_commit: None,
        };

        let make_runtime = || {
            NativeConversationRuntime::new(
                home.path(),
                crate::verifier::delegated_access(home.path(), &ws_a.workspace_id).unwrap(),
            )
        };
        let prompts = std::sync::Arc::new(Mutex::new(Vec::new()));
        let mut approval = Review {
            decision: LocalPermissionDecision::Approve,
            prompts: std::sync::Arc::clone(&prompts),
        };
        let lease = || host.holds_lease(&ws_a.workspace_id);
        let cancel = CancellationToken::new();
        let ctx = crate::runner::logical::LogicalTurn::fixture(
            &host,
            &ws_a.workspace_id,
            "turn-mcp-e2e-1",
        );
        let runtime = make_runtime().with_foreground_session(Some(ctx.session.clone()));
        let mut executor = runtime
            .begin_direct_turn_with_providers(
                DirectTurnOptions {
                    workspace_id: &ws_a.workspace_id,
                    workspace: &repo_a_root,
                    conversation_id: &conv_a,
                    turn_id: "turn-mcp-e2e-1",
                    host_epoch: &epoch_a,
                    holds_lease: &lease,
                    allowlist: &allowlist,
                },
                &mut approval,
                None,
                &cancel,
                vec![Box::new(provider.clone())],
            )
            .await
            .unwrap();

        let mcp_rpc = |method: &'static str, params: Value| {
            host.heartbeat_logical_input(&ws_a.workspace_id, &epoch_a)
                .unwrap();
            let token = token.clone();
            async move {
                let (status, body) = http_post_json(
                    addr,
                    &token,
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": method,
                        "params": params,
                    }),
                )
                .await;
                assert_eq!(status, 200, "unexpected HTTP status {status}: {body}");
                serde_json::from_str::<Value>(&body).unwrap()
            }
        };
        let parse_tool_payload = |response: &Value| -> Value {
            let text = response["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_else(|| {
                    panic!("MCP tool response must contain text content: {response}")
                });
            assert!(text.len() <= MAX_CONTROL_RESULT_BYTES);
            assert!(!text.contains("local_tool_result_ref"));
            assert!(!text.contains("read_tool_result"));
            let value: Value =
                serde_json::from_str(text).expect("MCP tool text must be valid JSON");
            assert_eq!(value, response["result"]["structuredContent"]);
            value
        };
        let archived_output = |receipt: &Value| {
            let reference = receipt["evidenceRef"].as_str().unwrap();
            let call_id = reference.strip_prefix("tool-result://mcp-").unwrap();
            uuid::Uuid::parse_str(call_id).unwrap();
            let db =
                rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
                    .unwrap();
            let raw:String=db.query_row("SELECT seg.value->'result' FROM foreground_execution_records x,json_each(x.record_json,'$.segments') seg WHERE logical_conversation_id=? AND seg.value->>'$.result.toolCallId'=?",rusqlite::params![conv_a,reference.strip_prefix("tool-result://").unwrap()],|r|r.get(0)).unwrap();
            let result: Value = serde_json::from_str(&raw).unwrap();
            assert!(
                !home
                    .path()
                    .join(format!("conversations/{conv_a}.jsonl"))
                    .exists()
            );
            assert_eq!(result["output"]["kind"], "local_tool_result_ref");
            let artifact: peer_store::ToolArtifactRef =
                serde_json::from_value(result["output"]["nativeContentRef"].clone()).unwrap();
            let window = ctx
                .session
                .read_artifact(&artifact, 0, artifact.bytes as usize, &|| false)
                .unwrap();
            let denied = || {
                assert!(
                    ctx.session
                        .read_artifact(&artifact, 0, 1, &|| false)
                        .is_err()
                )
            };
            let digest = &artifact.sha256;
            let id:String=db.query_row("SELECT artifact_id FROM foreground_artifacts WHERE content_digest=? ORDER BY rowid DESC LIMIT 1",[digest],|r|r.get(0)).unwrap();
            let file = home
                .path()
                .join(format!("project-runtime/private-result-{id}/{digest}.json"));
            let saved = std::fs::read(&file).unwrap();
            let mut broken = saved.clone();
            broken[0] ^= 1;
            std::fs::write(&file, broken).unwrap();
            denied();
            let restored = file.with_extension("original");
            std::fs::rename(&file, &restored).unwrap();
            denied();
            #[cfg(unix)]
            {
                let other = home.path().join("foreign-result");
                std::fs::write(&other, &saved).unwrap();
                std::os::unix::fs::symlink(&other, &file).unwrap();
                denied();
                std::fs::remove_file(&file).unwrap();
            }
            std::fs::rename(restored, &file).unwrap();
            std::fs::write(&file, saved).unwrap();
            db.execute(
                "UPDATE foreground_artifacts SET commit_state='pending' WHERE content_digest=?",
                [digest],
            )
            .unwrap();
            denied();
            db.execute("UPDATE foreground_artifacts SET commit_state='committed',generation=generation+1 WHERE content_digest=?",[digest]).unwrap();
            denied();
            db.execute("UPDATE foreground_artifacts SET generation=generation-1,tool_call_id='bad-'||tool_call_id WHERE content_digest=?",[digest]).unwrap();
            denied();
            db.execute("UPDATE foreground_artifacts SET tool_call_id=substr(tool_call_id,5) WHERE content_digest=?",[digest]).unwrap();
            assert!(
                ctx.session
                    .read_artifact(&artifact, 0, 1, &|| false)
                    .is_ok()
            );
            assert!(window.complete);
            serde_json::from_slice::<Value>(&window.bytes).unwrap()
        };

        // Drive AskBeforeLocal phase through the real HTTP MCP loopback + ControlBroker.
        let dispatched_id: String = broker
            .drive(&mut executor, async {
                // 1. initialize: must carry DIRECT_LEAD_INSTRUCTIONS even with session_id=Some(...)
                let init = mcp_rpc(
                    "initialize",
                    json!({
                        "protocolVersion": "2025-06-18",
                        "capabilities": {},
                        "clientInfo": {"name": "test-acp", "version": "1.0"}
                    }),
                )
                .await;
                let instructions = init["result"]["instructions"]
                    .as_str()
                    .expect("direct unbound MCP init must emit lead instructions");
                assert!(instructions.contains("matter_list"));
                assert!(instructions.contains("matter_dispatch"));
                assert!(instructions.contains("matter_cancel"));
                assert!(instructions.contains("matter_resolve"));
                let (notify_status, notify_body) = http_post_json(
                    addr,
                    &token,
                    json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                )
                .await;
                assert!(
                    (200..300).contains(&notify_status),
                    "unexpected notify status {notify_status}: {notify_body}"
                );

                // 2. tools/list: all 7 Matter tools visible.
                let listed_tools = mcp_rpc("tools/list", json!({})).await;
                let names: BTreeSet<&str> = listed_tools["result"]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|tool| tool["name"].as_str())
                    .collect();
                for expected in [
                    "matter_list",
                    "matter_read",
                    "matter_dispatch",
                    "matter_post",
                    "matter_cancel",
                    "matter_resolve",
                    "matter_handoff_run",
                ] {
                    assert!(
                        names.contains(expected),
                        "tools/list missing {expected}: {names:?}"
                    );
                }

                // 3. matter_list (read-only: 0 prompts under AskBeforeLocal).
                let list_resp = mcp_rpc(
                    "tools/call",
                    json!({"name": "matter_list", "arguments": {"include_closed":true}}),
                )
                .await;
                let list_env = parse_tool_payload(&list_resp);
                let list_out = &list_env["output"];
                assert_eq!(list_out["ok"], true, "{list_env:?}");
                assert!(list_env["evidenceRef"].is_string(), "{list_env:?}");
                assert_eq!(prompts.lock().unwrap().len(), 0);
                assert!(
                    list_out["needsYou"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .chain(list_out["active"].as_array().into_iter().flatten())
                        .any(|row| row["matterId"] == ready_id),
                    "matter_list should include seeded matter: {list_env:?}"
                );

                for group in ["needsYou", "active", "closed"] {
                    let rows = list_out[group].as_array().unwrap();
                    assert!(!rows.is_empty(), "{group}: {list_out}");
                    for row in rows {
                        let at = row["updatedAt"].as_str().unwrap();
                        assert!(chrono::DateTime::parse_from_rfc3339(at).is_ok());
                        let detail = service.get(&ws_a.workspace_id, row["matterId"].as_str().unwrap(), &DetailPage::default()).unwrap();
                        assert_eq!(row["updatedAt"], detail["matter"]["updatedAt"]);
                        for field in ["deliveryBinding", "runtimeIdentity", "launchSpec"] {
                            assert!(row["latestRun"].get(field).is_none(), "{row}");
                        }
                    }
                }

                // 4. matter_read by shorthand "#1" and cross-workspace isolation check (still 0 prompts).
                for address in ["1", "#1", ready_id.as_str()] {
                    let read = mcp_rpc(
                        "tools/call",
                        json!({"name":"matter_read","arguments":{"matter_id":address,"include_report":true,"include_spec":true}}),
                    )
                    .await;
                    let read_env = parse_tool_payload(&read);
                    let read_out = &read_env["output"];
                    assert_eq!(read_out["ok"], true, "{read_env:?}");
                    assert_eq!(read_out["matterId"], ready_id);
                    assert_eq!(read_out["reportContent"], ready_report);
                    assert!(read_out["specContent"].as_str().unwrap().ends_with("Ready spec.\n"));
                    assert_eq!(read_out["reportTruncated"], false);
                    if address == "#1" {
                        assert_eq!(archived_output(&read_env)["reportContent"], ready_report);
                    }
                }
                let workspace_read = |arguments| mcp_rpc("tools/call", json!({"name":"workspace_read","arguments":arguments}));
                let file = workspace_read(json!({"path":"whole-read.txt"})).await;
                assert_eq!(parse_tool_payload(&file)["output"]["content"], workspace_file);
                let file = workspace_read(json!({"path":"whole-read.txt","end_line":2})).await;
                let head = &parse_tool_payload(&file)["output"];
                assert_eq!(head["start_line"], 1);
                assert_eq!(head["end_line"], 2);
                assert_eq!(head["content"], "1\tWorkspace text line.\n2\tWorkspace text line.");

                let file = workspace_read(json!({"path":"large-read.txt"})).await;
                let file = parse_tool_payload(&file);
                let first_file = &file["output"];
                assert!(file["evidenceRef"].is_string());
                assert_eq!(first_file["contentTruncated"], true);
                let hint = first_file["readHint"].as_str().unwrap();
                assert!(hint.contains("start_line") && hint.contains("end_line"));
                let first_content = first_file["content"].as_str().unwrap();
                assert!(first_content.ends_with('\n'));
                assert!(large_file.starts_with(first_content));
                let next_line = first_file["nextStartLine"].as_u64().unwrap();
                assert_eq!(next_line, first_content.lines().count() as u64 + 1);
                assert!(next_line < 1200);

                let tail = workspace_read(json!({"path":"large-read.txt","start_line":next_line,"end_line":1200})).await;
                let tail = &parse_tool_payload(&tail)["output"];
                assert!(tail["contentTruncated"].is_null());
                assert_eq!(tail["start_line"], next_line);
                assert_eq!(tail["end_line"], 1200);
                assert_eq!(tail["total_lines"], 1200);
                let tail_content = tail["content"].as_str().unwrap();
                assert!(tail_content.starts_with(&format!("{next_line:>4}\trow {next_line:04} ")));
                assert!(tail_content.ends_with(&format!("1200\t{canary}")));
                let raw_tail = tail_content.lines().map(|row| row.split_once('\t').unwrap().1).collect::<Vec<_>>().join("\n");
                assert_eq!(format!("{first_content}{raw_tail}"), large_file);

                let ranged = workspace_read(json!({"path":"large-read.txt","start_line":100})).await;
                let ranged = &parse_tool_payload(&ranged)["output"];
                assert_eq!(ranged["contentTruncated"], true);
                let next_line = 100 + ranged["content"].as_str().unwrap().lines().count() as u64;
                assert_eq!(ranged["nextStartLine"], next_line);
                assert_eq!(ranged["end_line"], next_line - 1);

                let outside = workspace_read(json!({"path":"../secret","start_line":1,"end_line":1})).await;
                assert_eq!(outside["error"]["message"], "RESOURCE_DENIED");
                let protected = workspace_read(json!({"path":".env","start_line":1,"end_line":1})).await;
                assert_eq!(protected["error"]["message"], "RESOURCE_DENIED");
                assert!(!protected.to_string().contains("SENSITIVE_FILE_CANARY"));
                #[cfg(unix)]
                {
                    let linked = workspace_read(json!({"path":"linked-read.txt","start_line":1,"end_line":1})).await;
                    assert_eq!(linked["error"]["message"], "HOST_DENIED", "{linked}");
                }

                let page = mcp_rpc("tools/call", json!({"name":"matter_read","arguments":{
                    "matter_id":long_id,"include_report":true,"report_offset":0,"include_spec":true,"limit":200}})).await;
                let receipt = parse_tool_payload(&page);
                let first = &receipt["output"];
                assert_eq!(first["ok"], true);
                assert_eq!(first["matterId"], long_id);
                assert_eq!(first["number"], 2);
                assert!(first["lifecycleState"].is_string());
                assert!(first["revision"].is_u64());
                assert_eq!(first["reportTruncated"], true);
                assert_eq!(first["specTruncated"], true);
                assert_eq!(first["eventsTruncated"], true);
                let archived = archived_output(&receipt);
                let all_events = archived["events"].as_array().unwrap();
                let events = first["events"].as_array().unwrap();
                assert!(!events.is_empty() && events.len() < all_events.len());
                assert_eq!(events, &all_events[..events.len()]);
                assert_eq!(first["nextAfterSeq"], events.last().unwrap()["seq"]);
                assert_eq!(first["reportContent"], archived["reportContent"]);
                assert_eq!(first["specContent"], archived["specContent"]);
                assert_eq!(first["reportNextOffset"], 16 * 1024 - 2);
                assert_eq!(first["specNextOffset"], 16 * 1024);
                let page = mcp_rpc("tools/call", json!({"name":"matter_read","arguments":{
                    "matter_id":long_id,"include_report":true,"report_offset":first["reportNextOffset"],
                    "include_spec":true,"spec_offset":first["specNextOffset"],"after_seq":first["nextAfterSeq"],"limit":1}})).await;
                let second = parse_tool_payload(&page)["output"].clone();
                assert_eq!(second["reportTruncated"], false);
                assert_eq!(second["specTruncated"], false);
                assert_eq!(second["events"][0], all_events[events.len()]);
                let join = |key: &str| [first[key].as_str().unwrap(), second[key].as_str().unwrap()].concat();
                assert_eq!(join("reportContent").as_bytes(), long_report.as_bytes());
                assert_eq!(join("specContent"), expected_spec);

                let offset_read = |report_offset, spec_offset| mcp_rpc("tools/call", json!({"name":"matter_read","arguments":{
                    "matter_id":long_id,"include_report":true,"include_spec":true,"limit":1,"report_offset":report_offset,"spec_offset":spec_offset}}));
                let aligned = offset_read(16 * 1024 - 1, spec_bytes as u64 - 3).await;
                let aligned = &parse_tool_payload(&aligned)["output"];
                assert_eq!(aligned["reportOffset"], 16 * 1024 + 2);
                assert!(aligned["reportContent"].as_str().unwrap().starts_with("中文"));
                assert_eq!(aligned["specOffset"], spec_bytes);
                assert_eq!(aligned["specContent"], "");
                assert_eq!(aligned["specTruncated"], false);
                assert_eq!(aligned["specNextOffset"], Value::Null);
                let eof = offset_read(999999, u64::MAX).await;
                let eof = &parse_tool_payload(&eof)["output"];
                for (kind, bytes) in [("report", long_report.len()), ("spec", spec_bytes)] {
                    assert_eq!(eof[format!("{kind}Offset")], bytes);
                    assert_eq!(eof[format!("{kind}Content")], "");
                    assert_eq!(eof[format!("{kind}Truncated")], false);
                    assert_eq!(eof[format!("{kind}NextOffset")], Value::Null);
                }

                for offset in [json!(-1), json!(1.5), json!("0"), Value::Null] {
                    let invalid = mcp_rpc("tools/call", json!({"name":"matter_read","arguments":{
                        "matter_id":"#1","include_report":true,"report_offset":offset}})).await;
                    assert_validation_error(&invalid);
                }
                assert_eq!(prompts.lock().unwrap().len(), 0);

                let read_foreign = mcp_rpc(
                    "tools/call",
                    json!({"name":"matter_read","arguments":{"matter_id":foreign_id,
                        "include_spec":true,"include_report":true,"report_offset":0}}),
                )
                .await;
                let foreign_env = parse_tool_payload(&read_foreign);
                assert_eq!(foreign_env["ok"], false, "{foreign_env:?}");
                assert_eq!(foreign_env["error"], "NOT_FOUND", "{foreign_env:?}");
                assert_eq!(read_foreign["result"]["isError"], true);
                assert!(!foreign_env.to_string().contains("Foreign spec."));
                assert!(!foreign_env.to_string().contains("Foreign report canary."));
                assert!(foreign_env.get("output").is_none());
                assert_eq!(prompts.lock().unwrap().len(), 0);

                // 5. matter_dispatch with explicit runtime_spec (1 approval prompt under AskBeforeLocal).
                let dispatch_resp = mcp_rpc(
                    "tools/call",
                    json!({
                        "name": "matter_dispatch",
                        "arguments": {
                            "operation_id": "op-mcp-dispatch-1",
                            "title": "MCP dispatched work",
                            "goal": "Exercise external engine matter_dispatch.",
                            "done_means": ["Worker run is recorded."],
                            "spec_body": "Full spec over MCP.\n",
                            "workspace_mode": "read_only",
                            "isolation": "worktree",
                            "runtime_spec": {"instance_id": "codex-default"}
                        }
                    }),
                )
                .await;
                let dispatch_env = parse_tool_payload(&dispatch_resp);
                let dispatch_out = &dispatch_env["output"];
                assert_eq!(
                    dispatch_out["ok"], true,
                    "matter_dispatch failed: {dispatch_env:?}"
                );
                assert_eq!(prompts.lock().unwrap().len(), 1);
                let new_matter_id = dispatch_out["matterId"].as_str().unwrap().to_owned();
                let new_run_id = dispatch_out["runId"].as_str().unwrap().to_owned();
                assert!(!new_run_id.is_empty());

                let compact = mcp_rpc("tools/call", json!({"name":"matter_read","arguments":{
                    "matter_id":new_matter_id,"after_seq":0,"limit":1}})).await;
                let compact = parse_tool_payload(&compact)["output"].clone();
                let detail = service.get(&ws_a.workspace_id, &new_matter_id, &DetailPage::default()).unwrap();
                let run = &detail["runs"][0];
                let projected = &compact["activeRun"];
                assert_eq!(compact["activeRunId"], new_run_id);
                assert_eq!(projected, &compact["latestRun"]);
                assert_eq!(projected["runId"], new_run_id);
                assert_eq!(projected["sessionId"], new_run_id);
                assert_eq!(projected["state"], run["state"]);
                assert_eq!(projected["engine"], "codex");
                assert_eq!(projected["model"], run["runtimeIdentity"]["model"]);
                assert_eq!(projected["effort"], run["runtimeIdentity"]["effort"]);
                assert_eq!(projected["branch"], run["deliveryBinding"]["branch"]);
                assert!(run["deliveryBinding"]["worktreePath"].is_string(), "{run}");
                assert!(run["runtimeIdentity"].is_null(), "reserved has not launched: {run}");
                for field in ["worktreePath", "deliveryBinding", "runtimeIdentity", "launchSpec"] {
                    assert!(projected.get(field).is_none(), "{projected}");
                }
                assert!(compact.to_string().len() < 2560, "{compact}");

                // 6. matter_post (revision_request) to the dispatched Matter by shorthand "2" (prompt #2).
                let post_resp = mcp_rpc(
                    "tools/call",
                    json!({
                        "name": "matter_post",
                        "arguments": {
                            "matter_id": "2",
                            "kind": "revision_request",
                            "body": "Please double-check edge cases.",
                            "must_fix": ["Verify boundary conditions"],
                            "operation_id": "op-mcp-post-1"
                        }
                    }),
                )
                .await;
                let post_env = parse_tool_payload(&post_resp);
                assert_eq!(post_env["output"]["ok"], true, "{post_env:?}");
                assert_eq!(prompts.lock().unwrap().len(), 2);

                // 7. A live candidate cannot close before settlement (prompt #3).
                let read_new = mcp_rpc(
                    "tools/call",
                    json!({"name": "matter_read", "arguments": {"matter_id": new_matter_id}}),
                )
                .await;
                let new_rev = parse_tool_payload(&read_new)["output"]["revision"]
                    .as_u64()
                    .unwrap();
                let premature_resolve = mcp_rpc(
                    "tools/call",
                    json!({
                        "name": "matter_resolve",
                        "arguments": {
                            "matter_id": new_matter_id,
                            "operation_id": "op-mcp-resolve-premature",
                            "expected_revision": new_rev,
                            "outcome": "done",
                            "summary": "Trying to settle without report."
                        }
                    }),
                )
                .await;
                let err_env = parse_tool_payload(&premature_resolve);
                assert_eq!(err_env["ok"], false, "{err_env:?}");
                assert_eq!(err_env["error"], "SETTLEMENT_PENDING", "{err_env:?}");
                assert_eq!(prompts.lock().unwrap().len(), 3);

                // 8. matter_cancel(scope = "run_only") stops active run while keeping Matter open (prompt #4).
                let cancel_run = mcp_rpc(
                    "tools/call",
                    json!({
                        "name": "matter_cancel",
                        "arguments": {
                            "matter_id": new_matter_id,
                            "operation_id": "op-mcp-cancel-run",
                            "reason": "Stop stuck worker run only.",
                            "scope": "run_only"
                        }
                    }),
                )
                .await;
                let cancel_run_env = parse_tool_payload(&cancel_run);
                let cancel_run_out = &cancel_run_env["output"];
                assert_eq!(cancel_run_out["ok"], true, "{cancel_run_env:?}");
                assert_eq!(cancel_run_out["scope"], "run_only");
                // A reserved worker has a cancellation receipt but no execution result.
                assert_eq!(cancel_run_out["stoppedLive"], false, "{cancel_run_out}");
                assert_eq!(cancel_run_out["cancelledRunId"],new_run_id);
                assert_eq!(cancel_run_out["worker"]["disposition"], "cancelled", "{cancel_run_out}");
                assert_eq!(cancel_run_out["worker"]["fenced"], false);
                assert_eq!(cancel_run_out["worker"]["sessionId"], new_run_id);
                assert_ne!(cancel_run_out["status"], "cancelled");
                assert_eq!(prompts.lock().unwrap().len(), 4);

                let after_run_cancel = mcp_rpc(
                    "tools/call",
                    json!({"name": "matter_read", "arguments": {"matter_id": new_matter_id}}),
                )
                .await;
                let after_run_env = parse_tool_payload(&after_run_cancel);
                let pending = &after_run_env["output"];
                assert!(pending["activeRunId"].is_null(),"{pending}");
                assert_eq!(pending["latestRun"]["state"], "settled");
                assert_eq!(pending["latestRun"]["hostStatus"], "cancelled");
                let db=rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
                assert_eq!(db.query_row("SELECT count(*) FROM matter_results WHERE run_id=?",[&new_run_id],|r|r.get::<_,i64>(0)).unwrap(),0);

                // 9. matter_cancel(scope = "matter") cancels the Matter cleanly (prompt #5).
                let cancel_matter = mcp_rpc(
                    "tools/call",
                    json!({
                        "name": "matter_cancel",
                        "arguments": {
                            "matter_id": new_matter_id,
                            "operation_id": "op-mcp-cancel-matter",
                            "reason": "Superseded by another plan.",
                            "scope": "matter"
                        }
                    }),
                )
                .await;
                let cancel_matter_env = parse_tool_payload(&cancel_matter);
                assert_eq!(
                    cancel_matter_env["output"]["ok"], true,
                    "{cancel_matter_env:?}"
                );
                assert_eq!(cancel_matter_env["output"]["status"], "cancelled");
                assert_eq!(prompts.lock().unwrap().len(), 5);

                new_matter_id
            })
            .await;
        executor.finish().await.unwrap();
        ctx.close_fixture();
        assert!(!dispatched_id.is_empty());

        // Phase 2: FullLocal removes the permission prompt but keeps the Core closure gate.
        peer_store::PolicyStore::new(home.path())
            .update_existing(
                &ws_a.workspace_id,
                1,
                LocalAccessLevel::FullLocal,
                &crate::now_iso(),
            )
            .unwrap();
        let full_prompts = std::sync::Arc::new(Mutex::new(Vec::new()));
        let mut full_approval = Review {
            decision: LocalPermissionDecision::Approve,
            prompts: std::sync::Arc::clone(&full_prompts),
        };
        let ctx = crate::runner::logical::LogicalTurn::fixture(
            &host,
            &ws_a.workspace_id,
            "turn-mcp-e2e-full",
        );
        let runtime = make_runtime().with_foreground_session(Some(ctx.session.clone()));
        let mut full_executor = runtime
            .begin_direct_turn_with_providers(
                DirectTurnOptions {
                    workspace_id: &ws_a.workspace_id,
                    workspace: &repo_a_root,
                    conversation_id: &conv_a,
                    turn_id: "turn-mcp-e2e-full",
                    host_epoch: &epoch_a,
                    holds_lease: &lease,
                    allowlist: &allowlist,
                },
                &mut full_approval,
                None,
                &cancel,
                vec![Box::new(provider)],
            )
            .await
            .unwrap();
        broker
            .drive(&mut full_executor, async {
                let read_ready = mcp_rpc(
                    "tools/call",
                    json!({"name": "matter_read", "arguments": {"matter_id": ready_id}}),
                )
                .await;
                let rev = parse_tool_payload(&read_ready)["output"]["revision"]
                    .as_u64()
                    .unwrap();
                let resolved = mcp_rpc(
                    "tools/call",
                    json!({
                        "name": "matter_resolve",
                        "arguments": {
                            "matter_id": "#1",
                            "operation_id": "op-mcp-resolve-done",
                            "expected_revision": rev,
                            "outcome": "done",
                            "summary": "Accepted via external engine MCP."
                        }
                    }),
                )
                .await;
                let resolved_env = parse_tool_payload(&resolved);
                assert_eq!(resolved_env["ok"], false, "{resolved_env:?}");
                assert_eq!(resolved_env["error"], "SETTLEMENT_PENDING", "{resolved_env:?}");

                // Direct matter_cancel(scope = "matter") on a Matter with a live active Run
                // must clear activeRunId, mark latestRun cancelled, and retry idempotently
                // without expected_revision.
                let live_dispatch = mcp_rpc(
                    "tools/call",
                    json!({
                        "name": "matter_dispatch",
                        "arguments": {
                            "operation_id": "op-mcp-dispatch-direct-cancel", "subgoal_id":"direct-cancel",
                            "title": "Direct full cancel test",
                            "goal": "Verify scope=matter cancel clears activeRunId and retries idempotently.",
                            "done_means": ["Cancelled cleanly."],
                            "spec_body": "Spec for direct cancel.\n",
                            "workspace_mode": "read_only",
                            "isolation": "worktree",
                            "runtime_spec": {"instance_id": "codex-default"}
                        }
                    }),
                )
                .await;
                let live_matter_id = parse_tool_payload(&live_dispatch)["output"]["matterId"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                let live_run_id = parse_tool_payload(&live_dispatch)["output"]["runId"].as_str().unwrap().to_owned();
                let plan = host.supervisor().find_plan_by_session(&ws_a.workspace_id, &live_run_id).unwrap();
                let tree = Path::new(plan["deliveryBinding"]["worktreePath"].as_str().unwrap());
                std::fs::write(tree.join("draft"), "discard me").unwrap();
                let first_cancel = mcp_rpc(
                    "tools/call",
                    json!({
                        "name": "matter_cancel",
                        "arguments": {
                            "matter_id": live_matter_id,
                            "operation_id": "op-mcp-cancel-direct-active",
                            "reason": "Abort live run and close matter.",
                            "scope": "matter",
                            "cleanup_worktree": true
                        }
                    }),
                )
                .await;
                let first_env = parse_tool_payload(&first_cancel);
                assert_eq!(first_env["output"]["ok"], true, "{first_env:?}");
                assert_eq!(first_env["output"]["deduped"], false, "{first_env:?}");
                assert_eq!(first_env["output"]["status"], "cancelled", "{first_env:?}");
                assert_eq!(first_env["output"]["scope"], "matter", "{first_env:?}");

                assert_eq!(first_env["output"]["worktreeCleanup"]["reason"], "dirty_worktree", "{first_env:?}");
                assert!(tree.join("draft").is_file());

                let read_cancelled = mcp_rpc(
                    "tools/call",
                    json!({"name": "matter_read", "arguments": {"matter_id": live_matter_id}}),
                )
                .await;
                let read_cancelled_env = parse_tool_payload(&read_cancelled);
                assert_eq!(read_cancelled_env["output"].get("activeRun"), Some(&Value::Null));
                assert_eq!(
                    read_cancelled_env["output"].get("activeRunId"), Some(&Value::Null),
                    "matter_cancel(scope=matter) must clear activeRunId: {read_cancelled_env:?}"
                );
                assert_eq!(
                    read_cancelled_env["output"]["latestRun"]["state"], "settled",
                    "matter_cancel(scope=matter) must mark latestRun state cancelled: {read_cancelled_env:?}"
                );
                assert_eq!(
                    read_cancelled_env["output"]["latestRun"]["hostStatus"], "cancelled",
                    "matter_cancel(scope=matter) must mark latestRun hostStatus cancelled: {read_cancelled_env:?}"
                );

                // Retrying the exact same operation_id without expected_revision must be idempotent.
                let retry_cancel = mcp_rpc(
                    "tools/call",
                    json!({
                        "name": "matter_cancel",
                        "arguments": {
                            "matter_id": live_matter_id,
                            "operation_id": "op-mcp-cancel-direct-active",
                            "reason": "Abort live run and close matter.",
                            "scope": "matter",
                            "cleanup_worktree": true
                        }
                    }),
                )
                .await;
                let retry_env = parse_tool_payload(&retry_cancel);
                assert_eq!(retry_env["output"]["ok"], true, "{retry_env:?}");
                assert_eq!(retry_env["output"]["deduped"], true, "{retry_env:?}");
                assert_eq!(retry_env["output"]["status"], "cancelled", "{retry_env:?}");
                assert_eq!(retry_env["output"]["scope"], "matter", "{retry_env:?}");

                // Reusing the same operation_id with a different reason must still conflict.
                let conflict_cancel = mcp_rpc(
                    "tools/call",
                    json!({
                        "name": "matter_cancel",
                        "arguments": {
                            "matter_id": live_matter_id,
                            "operation_id": "op-mcp-cancel-direct-active",
                            "reason": "Different reason.",
                            "scope": "matter",
                            "cleanup_worktree": true
                        }
                    }),
                )
                .await;
                let conflict_env = parse_tool_payload(&conflict_cancel);
                assert_eq!(conflict_env["ok"], false, "{conflict_env:?}");
                assert_eq!(conflict_env["error"], "OPERATION_CONFLICT", "{conflict_env:?}");
                let force = mcp_rpc("tools/call", json!({"name":"matter_cancel","arguments":{
                    "matter_id":live_matter_id, "operation_id":"op-mcp-force-cleanup", "reason":"Discard approved.",
                    "cleanup_worktree":true, "force":true,
                }})).await;
                let force = parse_tool_payload(&force);
                assert_eq!(force["output"]["worktreeCleanup"], json!({"cleaned":true,"forced":true,
                    "branch":plan["deliveryBinding"]["branch"], "branchDeleted":true}), "{force}");
                assert!(force["evidenceRef"].is_string(), "{force}");
                assert!(!tree.exists());
                assert_eq!(std::fs::read_to_string(repo_a_root.join("note.txt")).unwrap(), "one\ntwo\n");

                let ended = mcp_rpc("tools/call", json!({"name":"matter_dispatch","arguments":{
                    "operation_id":"op-mcp-dispatch-ended-cleanup",
                    "title":"Ended run cleanup",
                    "goal":"Clean a linked worktree after its Run settles.",
                    "done_means":["The worktree and branch are gone."],
                    "spec_body":"Use a real managed worktree.\n",
                    "workspace_mode":"worktree", "isolation":"worktree",
                    "runtime_spec":{"instance_id":"peer-builtin"},
                }})).await;
                let ended = parse_tool_payload(&ended);
                assert_eq!(ended["output"]["ok"], true, "{ended}");
                let matter = ended["output"]["matterId"].as_str().unwrap();
                let run = ended["output"]["runId"].as_str().unwrap();
                let scope = &ws_a.workspace_id;
                let supervisor = host.supervisor();
                let plan = supervisor.find_plan_by_session(scope, run).unwrap();
                let path = plan["deliveryBinding"]["worktreePath"].as_str().unwrap();
                let branch = plan["deliveryBinding"]["branch"].as_str().unwrap();
                assert!(supervisor.fail_session(scope, run, "write_scope_changed", "Worker ended.", true).unwrap());
                service.pump(supervisor, scope, &conv_a).unwrap();
                // The v10 stop receipt owns the terminal projection. Do not rewrite the frozen run.
                let read = mcp_rpc("tools/call", json!({"name":"matter_read","arguments":{"matter_id":matter}})).await;
                let read = parse_tool_payload(&read);
                assert_eq!(read["output"]["activeRun"], Value::Null, "{read}");
                assert_eq!(read["output"]["latestRun"]["state"], "settled", "{read}");
                assert_eq!(read["output"]["latestRun"]["hostStatus"], "failed", "{read}");
                assert!(read["output"]["latestRun"].get("worktreePath").is_none(), "{read}");
                let internal = service.matter_read(scope, &json!({"matterId":matter})).unwrap();
                assert_eq!(internal["latestRun"]["worktreePath"], path, "{internal}");
                let cancelled = mcp_rpc("tools/call", json!({"name":"matter_cancel","arguments":{
                    "matter_id":matter, "operation_id":"op-mcp-cancel-settled",
                    "reason":"Cancel without cleaning the checkout.", "cleanup_worktree":false,
                }})).await;
                let cancelled = parse_tool_payload(&cancelled);
                assert_eq!(cancelled["output"]["status"], "cancelled", "{cancelled}");
                std::fs::write(Path::new(path).join("unpublished"),"keep until authorized").unwrap();
                let cleanup = |operation, force| mcp_rpc("tools/call", json!({"name":"matter_cancel","arguments":{
                    "matter_id":matter, "operation_id":operation, "reason":"Discard the ended Run.",
                    "cleanup_worktree":true, "force":force,
                }}));
                let kept = parse_tool_payload(&cleanup("op-mcp-ended-no-force", false).await);
                assert_eq!(kept["output"]["worktreeCleanup"]["reason"], "dirty_worktree", "{kept}");
                assert!(kept["output"]["worktreeCleanup"]["message"].as_str().unwrap().contains("force: true"));
                assert!(Path::new(path).is_dir());
                let forced = parse_tool_payload(&cleanup("op-mcp-ended-force", true).await);
                assert_eq!(forced["output"]["worktreeCleanup"], json!({
                    "cleaned":true, "forced":true, "branch":branch, "branchDeleted":true,
                }), "{forced}");
                assert_eq!(forced["output"]["worktree"], forced["output"]["worktreeCleanup"]);
                assert!(forced["evidenceRef"].is_string(), "{forced}");
                assert!(!Path::new(path).exists());
                use crate::supervisor::isolation_tests::git;
                assert!(!git(&repo_a_root, &["worktree", "list", "--porcelain"]).contains(path));
                assert!(git(&repo_a_root, &["branch", "--list", branch]).is_empty());
            })
            .await;
        full_executor.finish().await.unwrap();
        ctx.close_fixture();
        assert_eq!(
            full_prompts.lock().unwrap().len(),
            0,
            "FullLocal must not prompt for Peer Control Matter settlement"
        );
    }
    #[tokio::test]
    async fn adr160_native_and_mcp_use_the_same_project_turn_and_evidence() {
        use peer_protocol::runtime_manifest::RuntimePermissionLevel;
        use peer_runtime::control_mcp::{
            ControlBroker, McpScopeSpec, PeerControlMcpServer, project_control_capabilities,
        };
        use std::collections::BTreeSet;

        let home = tempfile::tempdir().unwrap();
        let (repo_a, _base_a) = git_change();
        let repo_b = tempfile::tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (ws_a, profile_a) = host.bind_workspace(repo_a.path(), Some("Peer A")).unwrap();
        let (ws_b, _) = host.bind_workspace(repo_b.path(), Some("Peer B")).unwrap();
        host.ensure_lease(&ws_a.workspace_id).unwrap();
        host.ensure_lease(&ws_b.workspace_id).unwrap();
        let epoch_a = host.coordination().lease_epoch(&ws_a.workspace_id).unwrap();
        let conv_a = host.logical_main(&profile_a).unwrap();

        let lead_scope = |matter: bool| McpScopeSpec {
            group_principal: (!matter).then(|| ws_a.workspace_id.clone()),
            bot_id: ws_a.workspace_id.clone(),
            workspace_id: ws_a.workspace_id.clone(),
            run_id: "run-direct-a".into(),
            attempt_id: "attempt-direct-a".into(),
            instance_id: "acp-antigravity".into(),
            role: HarnessRole::Direct,
            matter_id: matter.then(|| "matter".into()),
            session_id: matter.then(|| conv_a.clone()),
            spec_path: None,
            report_target_path: None,
            allowed_tools: peer_runtime::control_mcp::installed()
                .filter(|t| !matter || *t != peer_runtime::control_mcp::ControlTool::MatterCreate)
                .collect::<BTreeSet<_>>(),
            permission_tier: RuntimePermissionLevel::Ask,
            allow_global_memory: false,
            mail: Some(peer_runtime::control_mcp::MailScope {
                allowed_recipients: [ws_b.workspace_id.clone()].into_iter().collect(),
                parent_delivery_id: None,
                hop_count: 0,
                max_hops: 3,
            }),
        };
        let scope_spec = lead_scope(false);
        let binding = peer_protocol::runtime_harness::RuntimeBinding {
            kind: peer_protocol::runtime_harness::RuntimeKind::Codex,
            ..Default::default()
        };
        let instance_store = peer_runtime::manifest::RuntimeInstanceStore::new(home.path());
        let instance = instance_store.freeze(Some(&binding)).unwrap();
        // A Matter Lead has no user-request-only matter_create. Verify its
        // complete 30-tool inventory over the authenticated loopback as well.
        let matter_server = PeerControlMcpServer::mount(
            instance.manifest(),
            lead_scope(true),
            Arc::new(ControlBroker::new(project_control_output)),
        )
        .unwrap();
        let matter_mount = matter_server.bind_http().await.unwrap();
        for request in [
            json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{"protocolVersion":"2025-06-18"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        ] {
            http_post_json(
                matter_mount.local_addr(),
                matter_mount.bearer_token(),
                request,
            )
            .await;
        }
        let (_, listed) = http_post_json(
            matter_mount.local_addr(),
            matter_mount.bearer_token(),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
        )
        .await;
        let matter_tools: Value = serde_json::from_str(&listed).unwrap();
        assert_eq!(
            matter_tools["result"]["tools"].as_array().unwrap().len(),
            31
        );
        let allowlist = project_control_capabilities(&scope_spec);
        let broker = std::sync::Arc::new(ControlBroker::new(project_control_output));
        let server =
            PeerControlMcpServer::mount(instance.manifest(), scope_spec, broker.clone()).unwrap();
        let mount = server.bind_http().await.unwrap();
        let addr = mount.local_addr();
        let token = mount.bearer_token().to_owned();

        let repo_a_root = repo_a.path().canonicalize().unwrap();
        let provider = ExternalControlProvider {
            logical: None,
            workspace_id: ws_a.workspace_id.clone(),
            conversation_id: conv_a.clone(),
            root: repo_a_root.clone(),
            role: HarnessRole::Direct,
            matter_id: None,
            run_id: "run-direct-a".into(),
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global: false,
            steward: None,
            matter_host: Some(MatterControlHost {
                supervisor: std::sync::Arc::clone(host.runner().supervisor()),
                coordination: std::sync::Arc::clone(host.coordination()),
                epoch: epoch_a.clone(),
                holds_lease: true,
                control: LeadControl::UserRequest,
                bus_parent: None,
                anchors: vec!["msg-direct-1".into()],
                effects: Default::default(),
            }),
            task_commit: None,
        };

        let make_runtime = || {
            NativeConversationRuntime::new(
                home.path(),
                crate::verifier::delegated_access(home.path(), &ws_a.workspace_id).unwrap(),
            )
        };
        let prompts = std::sync::Arc::new(Mutex::new(Vec::new()));
        let mut approval = Review {
            decision: LocalPermissionDecision::Approve,
            prompts: std::sync::Arc::clone(&prompts),
        };
        let lease = || host.holds_lease(&ws_a.workspace_id);
        let cancel = CancellationToken::new();

        // Seed a real delivery, then exercise the same operation on both engines.
        let bus = host.supervisor().scheduler().bus().unwrap();
        let sent=crate::orchestration::services::mail(home.path(),bus,&ws_b.workspace_id,"owner","test-run","bus.send",&json!({"recipientBotId":ws_a.workspace_id,"kind":"question","title":"Ready?","summary":"Confirm readiness","operationId":"q1"})).unwrap();
        bus.store
            .transaction(|tx| tx.claim(&ws_a.workspace_id, crate::bot_bus::now()))
            .unwrap();
        let seed = crate::orchestration::services::event_waits::control(home.path(),&ws_a.workspace_id,"owner","project.wait.create",&json!({"kind":"timer_once","deadlineAt":"2099-02-03T00:00:00Z","operationId":"wait-seed"})).unwrap();
        let wait_id = &seed["wait"]["waitId"];
        std::fs::write(repo_a_root.join("symbol.rs"), "// test\nstruct BotProcess;").unwrap();
        let mut cases = [
            ("project_search", json!({"query":"BotProcess"})),
            ("bus_list_bots", json!({})),
            (
                "mail_send",
                json!({"to_bot_id":ws_b.workspace_id,"kind":"question","subject":"Build","body":"Ready?","idempotency_key":"q-round27"}),
            ),
            (
                "matter_create",
                json!({"brief":{"title":"A","goal":"Check","done_means":"checked"},"spec_body":"Original","operation_id":"create1"}),
            ),
            (
                "matter_spec_write",
                json!({"matter_id":null,"spec_body":"Updated","expected_revision":1,"operation_id":"spec1"}),
            ),
            (
                "matter_ask",
                json!({"matter_id":null,"operation_id":"ask1",
                "revision":1,"context_md":"Release","questions":[{"question_id":"scope","prompt":"Which cohort?",
                "allow_free_text":true,"options":[{"id":"pilot","label":"Pilot","recommended":true},
                {"id":"all","label":"Everyone"}]}]}),
            ),
            (
                "mail_reply",
                json!({"delivery_id":sent["deliveryId"],"summary":"yes","disposition":"answered","operation_id":"reply1"}),
            ),
            (
                "wait_create",
                json!({"operation_id":"clock-1","kind":"timer_once","once":true,"filter_json":{},"deadline_at":"2099-01-01T00:00:00Z"}),
            ),
            (
                "wait_cancel",
                json!({"operation_id":"cancel-1","wait_id":wait_id,"expected_version":1}),
            ),
            ("wait_show", json!({"wait_id":wait_id})),
            ("wait_list", json!({"limit":3})),
            ("worker_list", json!({"limit":5})),
            ("worktree_list", json!({"limit":5})),
            ("worktree_ps", json!({})),
            (
                "host_lease_request",
                json!({"resource":"local_port","port":7845,"operation_id":"lease1"}),
            ),
            ("host_lease_release", json!({"operation_id":"release1"})),
            (
                "host_lease_status",
                json!({"resource":"local_port","port":7845}),
            ),
            (
                "bus_broadcast",
                json!({"topic":"host.env.changed","severity":"advisory",
                "requested_action":"inform_only","target_filter":{"include_bot_ids":[ws_b.workspace_id]},
                "title":"Build","summary":"Ready","expects_reply":false,"idempotency_key":"broadcast1"}),
            ),
            // Lease release emits a host notice. Compare snapshots after it.
            ("mail_inbox", json!({"limit":1})),
        ];
        let state = provider.execution_state(None);
        {
            let mut state = state.lock().unwrap();
            state.holds_lease = true;
            state.matter.source = Some("msg-direct-1".into());
            state.matter.can_create = true;
            state.matter.origin_chat_id = Some(conv_a.clone());
        }
        let native = crate::provider::ProjectCapabilityProvider::with_coordination(
            home.path(),
            Arc::clone(host.runner().supervisor()),
            Arc::clone(host.coordination()),
            state,
        );
        let mut expected = vec![];
        {
            let ctx = crate::runner::logical::LogicalTurn::fixture(
                &host,
                &ws_a.workspace_id,
                "native-control",
            );
            let runtime = make_runtime().with_foreground_session(Some(ctx.session.clone()));
            let mut exec = runtime
                .begin_direct_turn_with_providers(
                    DirectTurnOptions {
                        workspace_id: &ws_a.workspace_id,
                        workspace: &repo_a_root,
                        conversation_id: &conv_a,
                        turn_id: "native-control",
                        host_epoch: &epoch_a,
                        holds_lease: &lease,
                        allowlist: &allowlist,
                    },
                    &mut approval,
                    None,
                    &cancel,
                    vec![Box::new(native)],
                )
                .await
                .unwrap();
            let mut subject = Value::Null;
            let mut host_lease = Value::Null;
            for (name, args) in &mut cases {
                if *name == "matter_spec_write" {
                    args["matter_id"] = subject["matterId"].clone();
                }
                if *name == "host_lease_release" {
                    args["lease_id"] = host_lease["leaseId"].clone();
                    args["fencing_token"] = host_lease["fencingToken"].clone();
                }
                if *name == "matter_ask" {
                    args["matter_id"] = subject["matterId"].clone();
                    args["revision"] = subject["revision"].clone();
                }
                let record = exec
                    .execute(ModelToolCall {
                        name: name.to_string(),
                        arguments: args.clone(),
                        native_chat: None,
                    })
                    .await
                    .unwrap();
                assert_eq!(
                    record.result["status"], "success",
                    "{name} {}",
                    record.result
                );
                assert!(!record.evidence_ref.is_empty());
                let out = record.result["output"].clone();
                assert_ne!(out["ok"], false, "{name}: {out}");
                if matches!(*name, "matter_create" | "matter_spec_write") {
                    assert!(out["specRef"].is_string());
                    subject = out.clone();
                }
                if *name == "host_lease_request" {
                    host_lease = out.clone();
                }
                if *name == "project_search" {
                    assert_eq!(out["items"][0]["path"], "symbol.rs", "{out}");
                    assert_eq!(out["items"][0]["line"], 2);
                    assert_eq!(out["items"][0]["text"], "struct BotProcess;");
                    assert_eq!(out["hits"], out["items"]);
                } else if *name == "bus_list_bots" {
                    assert!(
                        out["items"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|b| b["botId"] == ws_b.workspace_id)
                    );
                }
                expected.push(out);
            }
            exec.finish().await.unwrap();
            ctx.close_fixture();
        }
        let ctx = crate::runner::logical::LogicalTurn::fixture(
            &host,
            &ws_a.workspace_id,
            "turn-mcp-e2e-1",
        );
        let runtime = make_runtime().with_foreground_session(Some(ctx.session.clone()));
        let mut executor = runtime
            .begin_direct_turn_with_providers(
                DirectTurnOptions {
                    workspace_id: &ws_a.workspace_id,
                    workspace: &repo_a_root,
                    conversation_id: &conv_a,
                    turn_id: "turn-mcp-e2e-1",
                    host_epoch: &epoch_a,
                    holds_lease: &lease,
                    allowlist: &allowlist,
                },
                &mut approval,
                None,
                &cancel,
                vec![Box::new(provider.clone())],
            )
            .await
            .unwrap();

        let mcp_rpc = |method: &'static str, params: Value| {
            let token = token.clone();
            async move {
                let (status, body) = http_post_json(
                    addr,
                    &token,
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": method,
                        "params": params,
                    }),
                )
                .await;
                assert_eq!(status, 200, "unexpected HTTP status {status}: {body}");
                serde_json::from_str::<Value>(&body).unwrap()
            }
        };
        let parse_tool_payload = |response: &Value| -> Value {
            let text = response["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_else(|| {
                    panic!("MCP tool response must contain text content: {response}")
                });
            assert!(text.len() <= MAX_CONTROL_RESULT_BYTES);
            assert!(!text.contains("local_tool_result_ref"));
            assert!(!text.contains("read_tool_result"));
            let value: Value =
                serde_json::from_str(text).expect("MCP tool text must be valid JSON");
            assert_eq!(value, response["result"]["structuredContent"]);
            value
        };

        broker.drive(&mut executor,async{
            mcp_rpc("initialize",json!({"protocolVersion":"2025-06-18"})).await;
            http_post_json(addr,&token,json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await;
            let listed=mcp_rpc("tools/list",json!({})).await;
            let names=listed["result"]["tools"].as_array().unwrap().iter().map(|t|t["name"].as_str().unwrap()).collect::<BTreeSet<_>>();
            assert_eq!(names,peer_runtime::control_mcp::installed().map(|t|t.wire_name()).collect());
            let native=crate::orchestration::services::manifests().collect::<std::collections::BTreeMap<_,_>>();
            let context=peer_protocol::orchestration::agent_context("test");
            assert_eq!(native.len(),39); // Matter turns also exclude the four owner-turn group tools.
            for tool in listed["result"]["tools"].as_array().unwrap().iter().chain(matter_tools["result"]["tools"].as_array().unwrap()){
                let name=tool["name"].as_str().unwrap();
                assert_eq!(tool["inputSchema"],native[name]["inputSchema"],"{name}");
                if let Some(action)=name.strip_prefix("group_") {
                    let route=peer_protocol::orchestration::MANAGED.iter().find(|r|r.wire==name).unwrap();
                    assert_eq!(route.paths,vec![vec!["group",action]]);
                    assert!(matter_tools["result"]["tools"].as_array().unwrap().iter().all(|t|t["name"]!=name));
                    continue;
                }
                let commands=context["commands"].as_array().unwrap().iter().filter(|c|c["mcp"]==name).collect::<Vec<_>>();
                assert!(!commands.is_empty(),"{name}");
                for command in commands{assert_eq!(command["mcpInputSchema"],tool["inputSchema"],"{name}");}
            }
            let missing=mcp_rpc("tools/call",json!({"name":"worktree_cleanup_preview","arguments":{}})).await;
            assert_validation_error(&missing);
            assert!(names.contains("matter_ask")); assert!(names.contains("matter_cite_reply"));
            assert!(!names.contains("answer_gate") && !names.contains("matter_answer"));
            let forbidden=mcp_rpc("tools/call",json!({"name":"worktree_cleanup_run","arguments":{"worktree_id":"w","preview_id":"p","expected_version":1,"operation_id":"o","force":true}})).await;
            assert_validation_error(&forbidden);
            for ((name,args),original) in cases.iter().zip(expected){
                let response=mcp_rpc("tools/call",json!({"name":name,"arguments":args})).await;
                let receipt=parse_tool_payload(&response);
                assert!(receipt["evidenceRef"].as_str().unwrap().starts_with("tool-result://mcp-"));
                let mut actual=receipt["output"].clone();
                if matches!(*name,"matter_ask"|"mail_send"|"mail_reply"|"wait_create"|"wait_cancel"|"matter_spec_write"|"host_lease_request"|"host_lease_release"|"bus_broadcast"){assert_eq!(actual["replayed"],true);actual["replayed"]=false.into();}
                assert_eq!(actual,original,"{name}");
            }
            let denied=mcp_rpc("tools/call",json!({"name":"project_search","arguments":{"query":"q","workspace_id":ws_b.workspace_id}})).await;
            assert_validation_error(&denied);
            assert!(server.revoke_scope("run-direct-a","attempt-direct-a"));
            let revoked=mcp_rpc("tools/list",json!({})).await;
            assert_eq!(revoked["error"]["message"],"SCOPE_REVOKED");
        }).await;
    }

    #[tokio::test]
    async fn external_control_handoff_and_post_record_effects_and_admit_promotion() {
        use peer_protocol::{
            ConversationStopObservation, NativeProcessRecorder,
            runtime_harness::{RuntimeBinding, RuntimeFrozenIdentity, RuntimeKind},
            runtime_manifest::RuntimePermissionLevel,
        };
        use peer_runtime::{
            control_mcp::{
                ControlBroker, ControlTool, McpScopeSpec, PeerControlMcpServer,
                project_control_capabilities,
            },
            conversation_host::{DirectTurnOptions, NativeConversationRuntime},
            session_host::LocalPermissionDecision,
        };
        use peer_store::{NewConversationExecution, NewProjectConversation};
        use std::collections::BTreeSet;

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().canonicalize().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (ws, profile) = host.bind_workspace(&root, Some("Lead")).unwrap();
        host.ensure_lease(&ws.workspace_id).unwrap();
        let epoch = host.lease_epoch(&ws.workspace_id).unwrap();
        let conv_id = host.logical_main(&profile).unwrap();
        let service = MatterService::new(home.path());

        let scope = McpScopeSpec {
            group_principal: None,
            bot_id: ws.workspace_id.clone(),
            workspace_id: ws.workspace_id.clone(),
            run_id: "run-lead-promo".into(),
            attempt_id: "attempt-lead-promo".into(),
            instance_id: "acp-lead".into(),
            role: HarnessRole::Direct,
            matter_id: None,
            session_id: Some(conv_id.clone()),
            spec_path: None,
            report_target_path: None,
            allowed_tools: BTreeSet::from([
                ControlTool::MatterDispatch,
                ControlTool::MatterHandoffRun,
                ControlTool::MatterPost,
            ]),
            permission_tier: RuntimePermissionLevel::AutoWorkspace,
            allow_global_memory: false,
            mail: None,
        };
        let allowlist = project_control_capabilities(&scope);
        let binding = RuntimeBinding {
            kind: RuntimeKind::Codex,
            ..Default::default()
        };
        let instance = peer_runtime::manifest::RuntimeInstanceStore::new(home.path())
            .freeze(Some(&binding))
            .unwrap();
        let broker = Arc::new(ControlBroker::new(project_control_output));
        let server =
            PeerControlMcpServer::mount(instance.manifest(), scope, broker.clone()).unwrap();
        let mount = server.bind_http().await.unwrap();
        let addr = mount.local_addr();
        let token = mount.bearer_token().to_owned();

        let effects = Arc::new(Mutex::new(ExternalMatterEffects::default()));
        let provider = ExternalControlProvider {
            logical: None,
            workspace_id: ws.workspace_id.clone(),
            conversation_id: conv_id.clone(),
            root: root.clone(),
            role: HarnessRole::Direct,
            matter_id: None,
            run_id: "run-lead-promo".into(),
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global: false,
            steward: None,
            matter_host: Some(MatterControlHost {
                supervisor: Arc::clone(host.runner().supervisor()),
                coordination: Arc::clone(host.coordination()),
                epoch: epoch.clone(),
                holds_lease: true,
                control: LeadControl::UserRequest,
                bus_parent: None,
                anchors: vec!["msg-lead-1".into()],
                effects: Arc::clone(&effects),
            }),
            task_commit: None,
        };

        let make_runtime = || {
            NativeConversationRuntime::new(
                home.path(),
                crate::verifier::delegated_access(home.path(), &ws.workspace_id).unwrap(),
            )
        };
        let mut approval = Review {
            decision: LocalPermissionDecision::Approve,
            prompts: Arc::new(Mutex::new(Vec::new())),
        };
        let lease = || host.holds_lease(&ws.workspace_id);
        let cancel = CancellationToken::new();
        let ctx = crate::runner::logical::LogicalTurn::fixture(
            &host,
            &ws.workspace_id,
            "turn-lead-promo",
        );
        let runtime = make_runtime().with_foreground_session(Some(ctx.session.clone()));
        let mut executor = runtime
            .begin_direct_turn_with_providers(
                DirectTurnOptions {
                    workspace_id: &ws.workspace_id,
                    workspace: &root,
                    conversation_id: &conv_id,
                    turn_id: "turn-lead-promo",
                    host_epoch: &epoch,
                    holds_lease: &lease,
                    allowlist: &allowlist,
                },
                &mut approval,
                None,
                &cancel,
                vec![Box::new(provider)],
            )
            .await
            .unwrap();

        let mcp_call = |name: &'static str, arguments: Value| {
            let token = token.clone();
            async move {
                let (status, body) = http_post_json(
                    addr,
                    &token,
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": {"name": name, "arguments": arguments},
                    }),
                )
                .await;
                assert_eq!(status, 200, "status={status}: {body}");
                let response: Value = serde_json::from_str(&body).unwrap();
                let text = response["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap_or_else(|| panic!("expected MCP content text for {name}, got: {body}"));
                serde_json::from_str::<Value>(text).unwrap()
            }
        };

        let (matter_id, first_run, handed_run) = broker
            .drive(&mut executor, async {
                let _ = http_post_json(
                    addr,
                    &token,
                    json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                )
                .await;
                let _ = http_post_json(
                    addr,
                    &token,
                    json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                )
                .await;

                let dispatched = mcp_call(
                    "matter_dispatch",
                    json!({
                        "operation_id": "ext-dispatch-1",
                        "title": "External dispatch",
                        "goal": "Verify promotion after handoff and post",
                        "done_means": ["Verified"],
                        "spec_body": "Spec body\n","delivery_contract":"research_report",
                        "isolation": "none",
                    }),
                )
                .await;
                assert_eq!(dispatched["output"]["ok"], true, "{dispatched}");
                let matter_id = dispatched["output"]["matterId"].as_str().unwrap().to_owned();
                let first_run = dispatched["output"]["runId"].as_str().unwrap().to_owned();

                // Handoff while first write run is still queued.
                let handed = mcp_call(
                    "matter_handoff_run",
                    json!({
                        "matter_id": matter_id,
                        "operation_id": "ext-handoff-1",
                        "brief": "Take over while previous run was queued.\n",
                    }),
                )
                .await;
                assert_eq!(handed["output"]["ok"], true, "{handed}");
                let handed_run = handed["output"]["runId"].as_str().unwrap().to_owned();
                assert_ne!(handed_run, first_run);

                // Immediately admitted and promotable without an extra pump.
                let handed_plan = host
                    .supervisor()
                    .find_plan_by_session(&ws.workspace_id, &handed_run)
                    .unwrap();
                assert!(service.execution_admitted(&ws.workspace_id, &handed_plan));
                let promoted = host
                    .supervisor()
                    .promote_queued(&ws.workspace_id, true)
                    .unwrap();
                assert_eq!(promoted.start, vec![handed_run.clone()]);

                // Complete handed_run with a resumable checkpoint, then trigger revision_request over MCP.
                let at = "2026-12-11T00:00:00.000Z";
                let store = host.conversations();
                let worker = store
                    .create_project_conversation(&NewProjectConversation {
                        id:None,title:"Worker",workspace_id:&ws.workspace_id,workspace_path:root.to_str(),role:"work_session",parent_conversation_id:Some(&conv_id),mode:"goal",created_at:at
                    },None,None)
                    .unwrap();
                let worker_id = worker["id"].as_str().unwrap().to_owned();
                let history = store.read_committed(&worker_id, None, 1024 * 1024).unwrap();
                let owner = NativeProcessRecorder {
                    boot_id: "boot".into(),
                    pid: std::process::id(),
                    pid_start: "start".into(),
                    host_id: "host".into(),
                    acquired_at: at.into(),
                };
                let (mut exec_token, _) = store
                    .claim_worker_tool_execution(
                        &history,
                        &NewConversationExecution {
                            stream_id: "s-ext",
                            engine: "peer-native",
                            owner: &owner,
                            attribution: &json!({
                                "id":"s-ext","streamId":"s-ext","at":at,"modelProviderId":"test::test",
                                "model":"test","role":"work_session","workspaceId":ws.workspace_id,"runId":handed_plan["planId"],"attemptId":"a-0",
                                "runtimeKind":"peer","runtimeInstanceId":"peer-builtin","source":"peer_provider",
                            }),
                            selected_model: None,
                            at,
                        },
                        &ws.workspace_id,&conv_id,
                    )
                    .unwrap();
                store.stop_conversation_admission(&mut exec_token, at).unwrap();
                store
                    .finish_conversation_execution(
                        &mut exec_token,
                        &ConversationStopObservation {
                            owner,
                            observed_at: at.into(),
                            runner_idle: true,
                            admission_closed: true,
                            handles_ended: true,
                        },
                        at,
                    )
                    .unwrap();
                let usage = store.commit_conversation_usage(&exec_token).unwrap();
                store
                    .acknowledge_conversation_usage(&mut exec_token, usage, at)
                    .unwrap();
                let mut completed = host
                    .supervisor()
                    .find_plan_by_session(&ws.workspace_id, &handed_run)
                    .unwrap();
                completed["delegationOrigin"]["workerConversationId"] = json!(worker_id);
                host.supervisor().save_plan_json(&completed).unwrap();
                crate::matter::tests::finish_fixture(&service,&ws.workspace_id,&matter_id,&handed_run,0,"finalized");
                let revised = mcp_call(
                    "matter_post",
                    json!({
                        "matter_id": matter_id,
                        "operation_id": "ext-rev-1",
                        "kind": "revision_request",
                        "body": "Follow up on epoch 1.",
                    }),
                )
                .await;
                assert_eq!(revised["output"]["ok"], true, "{revised}");

                let epoch1_plan = host
                    .supervisor()
                    .find_plan_by_session(&ws.workspace_id, &handed_run)
                    .unwrap();
                assert_eq!(epoch1_plan["delegationOrigin"]["followUpEpoch"], 1);
                assert!(service.execution_admitted(&ws.workspace_id, &epoch1_plan));
                let promoted_rev = host
                    .supervisor()
                    .promote_queued(&ws.workspace_id, true)
                    .unwrap();
                assert_eq!(promoted_rev.start, vec![handed_run.clone()]);

                (matter_id, first_run, handed_run)
            })
            .await;
        executor.finish().await.unwrap();

        // Settling the external turn propagates spawned/messaged session IDs and matter_changes.
        let mut content = crate::runner::codex::TurnContent {
            reply: "Dispatched, handed off, and requested revision.".into(),
            matter_effects: effects,
            ..Default::default()
        };
        let input = crate::ProjectInput {
            input_id: "in-ext-promo".into(),
            runtime_override: None,
            locked_runtime: None,
            workspace_id: ws.workspace_id.clone(),
            thread_target: crate::matter::ConversationThreadTarget::MainChat,
            memory_proposal_epoch: None,
            memory_source_origin: Default::default(),
            surface: "desktop".into(),
            text: "Manage the matter".into(),
            anchor_refs: Vec::new(),
            quote_refs: Vec::new(),
            task_refs: Vec::new(),
            attachment_refs: Vec::new(),
            attachments: None,
            resource_feedback: None,
            created_at: crate::now_iso(),
            memory_source_admission: None,
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        let opts = crate::RunTurnOptions {
            workspace_id: &ws.workspace_id,
            workspace_path: &root,
            conversation_id: &conv_id,
            kind: "user",
            user_inputs: std::slice::from_ref(&input),
            wake_events: &[],
            holds_lease: true,
            manual_trial: false,
            worker_model_selection: Value::Null,
        };
        let prepared = ctx
            .clone()
            .scoped(|| host.runner().prepare_external_turn_input(&opts, None))
            .unwrap();
        let frozen = RuntimeFrozenIdentity {
            control_fingerprint: None,
            fast_mode: None,
            run_runtime_kind: RuntimeKind::Acp,
            runtime_instance_id: "acp-lead".into(),
            manifest_id: Some("antigravity_acp".into()),
            instance_config_fingerprint: None,
            model: Some("test-model".into()),
            effort: None,
            profile_revision: None,
            model_provider_id: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: prepared.turn_id.clone(),
            turn_id: prepared.turn_id.clone(),
            attempt_id: prepared.turn_id.clone(),
        };
        let outcome = ctx
            .clone()
            .scoped(|| {
                host.runner().settle_external_turn(
                    &opts,
                    &frozen,
                    &prepared,
                    "reply-ext-1",
                    &mut content,
                    Ok(()),
                )
            })
            .unwrap();
        assert_eq!(
            outcome.spawned_session_ids,
            vec![first_run, handed_run.clone()]
        );
        assert_eq!(outcome.messaged_session_ids, vec![handed_run]);
        assert_eq!(outcome.matter_changes.len(), 3);
        assert!(
            outcome
                .matter_changes
                .iter()
                .all(|change| change["matterId"] == matter_id)
        );
    }

    #[tokio::test]
    async fn worker_cross_matter_read_only_lists_and_reads_same_bot_history_while_blocking_writes_and_foreign_bots()
     {
        use peer_protocol::{LocalAccessLevel, runtime_manifest::RuntimePermissionLevel};
        use peer_runtime::control_mcp::{
            ControlBroker, ControlTool, McpScopeSpec, PeerControlMcpServer,
            project_control_capabilities,
        };

        let brief =
            |title: &str, goal: &str, constraints: Vec<&str>, done: &str| -> crate::matter::Brief {
                serde_json::from_value(json!({
                    "title": title,
                    "goal": goal,
                    "constraints": constraints,
                    "doneMeans": done,
                }))
                .unwrap()
            };

        let home = tempfile::tempdir().unwrap();
        let ws_a = tempfile::tempdir().unwrap();
        let ws_b = tempfile::tempdir().unwrap();
        let root_a = ws_a.path().canonicalize().unwrap();
        let root_b = ws_b.path().canonicalize().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (entry_a, profile_a) = host.bind_workspace(&root_a, None).unwrap();
        let main_cid_a = host.logical_main(&profile_a).unwrap();
        let (entry_b, _) = host.bind_workspace(&root_b, None).unwrap();
        let scope_a = &entry_a.workspace_id;
        let scope_b = &entry_b.workspace_id;
        host.ensure_lease(scope_a).unwrap();
        host.ensure_lease(scope_b).unwrap();
        let epoch_a = host.coordination().lease_epoch(scope_a).unwrap();
        crate::verifier::delegated_access(home.path(), scope_a).unwrap();
        let policy = peer_store::PolicyStore::new(home.path());
        let current = policy.read_existing(scope_a).unwrap();
        policy
            .update_existing(
                scope_a,
                current.revision,
                LocalAccessLevel::FullLocal,
                &crate::now_iso(),
            )
            .unwrap();

        let service = MatterService::new(home.path());
        // Seed historical Matter #1 on Bot A with a spec, submitted report, worktreePath, and secrets that must be redacted.
        let m1_commit = service
            .create_with_spec(
                scope_a,
                "op-m1-create",
                brief(
                    "Legacy spec #1",
                    "Historical ADR baseline",
                    vec!["Preserve read-only boundary"],
                    "Documented",
                ),
                "Historical spec body baseline",
            )
            .unwrap();
        let m1_id = m1_commit.receipt["matterId"].as_str().unwrap().to_owned();
        let m1_run = "run-m1-hist";
        peer_store::matter::MatterStore::new(home.path())
            .write(scope_a, |tx| {
                tx.link_run(
                    &m1_id,
                    m1_run,
                    0,
                    &json!({
                        "runId": m1_run,
                        "sessionId": m1_run,
                        "followUpEpoch": 0,
                        "role": "worker",
                        "state": "running",
                        "executionMode": "read_only_research",
                        "briefRevision": 1,
                        "deliveryContract": "research_report",
                        "deliveryBinding": {"worktreePath": "/tmp/leaked-worktree-path"}
                    }),
                )
            })
            .unwrap();
        service
            .matter_submit(
                scope_a,
                &json!({
                    "matterId": m1_id,
                    "operationId": "op-m1-submit",
                    "shortSummary": "Done #1",
                    "reportBody": "Historical report findings baseline",
                    "runId": m1_run,
                }),
                false,
            )
            .unwrap();
        // Simulate legacy persisted spec & report files with credentials to verify read-time redaction.
        let m1_root = home.path().join("project-runtime/matters").join(&m1_id);
        for rel in ["spec/v1.md", "spec.md"] {
            std::fs::write(
                m1_root.join(rel),
                "Historical spec body with token sk-ant-api03-secret1234567890abcdef1234567890",
            )
            .unwrap();
        }
        for rel in [
            format!("runs/{m1_run}/report.v1.md"),
            format!("runs/{m1_run}/report.md"),
        ] {
            std::fs::write(
                m1_root.join(rel),
                "Historical report findings ghp_abcdefghijklmnopqrstuvwxyz1234567890",
            )
            .unwrap();
        }

        // Seed active Matter #2 on Bot A (the Worker's own bound Matter).
        let m2_commit = service
            .create_with_spec(
                scope_a,
                "op-m2-create",
                brief("Current task #2", "Redo #1", vec![], "Completed"),
                "Current task #2 spec body",
            )
            .unwrap();
        let m2_id = m2_commit.receipt["matterId"].as_str().unwrap().to_owned();
        let worker_run_id = "run-m2-worker";
        peer_store::matter::MatterStore::new(home.path())
            .write(scope_a, |tx| {
                tx.link_run(
                    &m2_id,
                    worker_run_id,
                    0,
                    &json!({
                        "runId": worker_run_id,
                        "sessionId": worker_run_id,
                        "followUpEpoch": 0,
                        "role": "worker",
                        "state": "running",
                        "executionMode": "write",
                        "briefRevision": 1,
                        "deliveryContract": "code_patch",
                    }),
                )
            })
            .unwrap();

        // Seed cancelled Matter #3 on Bot A to verify include_closed=true listing AND protected_history withholding.
        let m3_commit = service
            .create_with_spec(
                scope_a,
                "op-m3-create",
                brief("Cancelled task #3", "Withheld history", vec![], "Archived"),
                "Sensitive cancelled spec that must be withheld",
            )
            .unwrap();
        let m3_id = m3_commit.receipt["matterId"].as_str().unwrap().to_owned();
        service
            .cancel(
                scope_a,
                "op-m3-cancel",
                &m3_id,
                peer_store::matter::MatterVersions {
                    revision: 1,
                    brief_revision: Some(1),
                },
                "archived for history test",
            )
            .unwrap();

        // Seed foreign Matter #1 on Bot B (must NEVER be visible to Bot A's Worker).
        let foreign_commit = service
            .create_with_spec(
                scope_b,
                "op-foreign-create",
                brief(
                    "Foreign bot secret matter",
                    "Private to Bot B",
                    vec![],
                    "Private",
                ),
                "Foreign bot confidential spec",
            )
            .unwrap();
        let foreign_id = foreign_commit.receipt["matterId"]
            .as_str()
            .unwrap()
            .to_owned();

        let worker_conv = host
            .conversations()
            .create_project_conversation(
                &peer_store::NewProjectConversation {
                    id: None,
                    title: "Worker",
                    workspace_id: scope_a,
                    workspace_path: root_a.to_str(),
                    role: "work_session",
                    parent_conversation_id: Some(&main_cid_a),
                    mode: "goal",
                    created_at: "2026-12-18T00:00:00.000Z",
                },
                None,
                None,
            )
            .unwrap();
        let worker_cid = worker_conv["id"].as_str().unwrap().to_owned();
        let spec = McpScopeSpec {
            group_principal: None,
            bot_id: scope_a.clone(),
            workspace_id: scope_a.clone(),
            run_id: worker_run_id.into(),
            attempt_id: "attempt-m2".into(),
            instance_id: "codex-default".into(),
            role: HarnessRole::Worker,
            matter_id: Some(m2_id.clone()),
            session_id: Some(worker_cid.clone()),
            spec_path: None,
            report_target_path: None,
            allowed_tools: [
                ControlTool::MatterList,
                ControlTool::MatterRead,
                ControlTool::MatterUpdate,
                ControlTool::MatterPost,
                ControlTool::MatterSubmit,
                ControlTool::MatterDispatch,
                ControlTool::MatterCancel,
                ControlTool::MatterResolve,
                ControlTool::MatterHandoffRun,
            ]
            .into(),
            permission_tier: RuntimePermissionLevel::FullAccess,
            allow_global_memory: false,
            mail: None,
        };
        let allowlist = project_control_capabilities(&spec);
        let manifest = peer_runtime::manifest::RuntimeInstanceStore::new(home.path())
            .freeze(Some(&peer_protocol::runtime_harness::RuntimeBinding {
                kind: peer_protocol::runtime_harness::RuntimeKind::Codex,
                ..Default::default()
            }))
            .unwrap();
        let broker = Arc::new(ControlBroker::new(project_control_output));
        let server =
            PeerControlMcpServer::mount(manifest.manifest(), spec, broker.clone()).unwrap();
        let mount = server.bind_http().await.unwrap();
        let addr = mount.local_addr();
        let token = mount.bearer_token().to_owned();

        let call_mcp_raw = |name: &'static str, arguments: Value| {
            let token = token.clone();
            async move {
                let (status, body) = http_post_json(
                    addr,
                    &token,
                    json!({
                        "jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                            "name": name, "arguments": arguments,
                        },
                    }),
                )
                .await;
                assert_eq!(status, 200, "{body}");
                serde_json::from_str::<Value>(&body).unwrap()
            }
        };
        let call_mcp = |name: &'static str, arguments: Value| {
            let token = token.clone();
            async move {
                let (status, body) = http_post_json(
                    addr,
                    &token,
                    json!({
                        "jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                            "name": name, "arguments": arguments,
                        },
                    }),
                )
                .await;
                assert_eq!(status, 200, "{body}");
                let response: Value = serde_json::from_str(&body).unwrap();
                let text = response["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap_or_else(|| panic!("expected MCP content text for {name}, got: {body}"));
                serde_json::from_str::<Value>(text).unwrap()
            }
        };

        let access = crate::verifier::delegated_access(home.path(), scope_a).unwrap();
        let provider = ExternalControlProvider {
            logical: None,
            workspace_id: scope_a.clone(),
            conversation_id: main_cid_a.clone(),
            root: root_a.clone(),
            role: HarnessRole::Worker,
            matter_id: Some(m2_id.clone()),
            run_id: worker_run_id.into(),
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global: false,
            steward: None,
            matter_host: None,
            task_commit: None,
        };
        let mut review = Review {
            decision: LocalPermissionDecision::Approve,
            prompts: Arc::new(Mutex::new(Vec::new())),
        };
        let lease = || host.holds_lease(scope_a);
        let cancel = CancellationToken::new();
        let ctx =
            crate::runner::logical::LogicalTurn::fixture(&host, scope_a, "turn-worker-xmatter");
        let runtime = NativeConversationRuntime::new(home.path(), access)
            .with_foreground_session(Some(ctx.session.clone()));
        let mut executor = runtime
            .begin_direct_turn_with_providers(
                DirectTurnOptions {
                    workspace_id: scope_a,
                    workspace: &root_a,
                    conversation_id: &main_cid_a,
                    turn_id: "turn-worker-xmatter",
                    host_epoch: &epoch_a,
                    holds_lease: &lease,
                    allowlist: &allowlist,
                },
                &mut review,
                None,
                &cancel,
                vec![Box::new(provider)],
            )
            .await
            .unwrap();
        let _ = profile_a;

        broker
            .drive(&mut executor, async {
                let (init_status, _) = http_post_json(
                    addr,
                    &token,
                    json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}),
                )
                .await;
                assert_eq!(init_status, 200);
                let _ = http_post_json(
                    addr,
                    &token,
                    json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                )
                .await;

                // 1. Positive: Worker lists same-Bot Matters (including closed #3) and sees NO foreign Bot B matters.
                let list_env = call_mcp("matter_list", json!({"include_closed": true, "limit": 20})).await;
                let list_out = &list_env["output"];
                assert_eq!(list_out["ok"], true, "{list_env}");
                assert_eq!(list_out["readOnlyReference"], true, "{list_out}");
                assert_eq!(
                    list_out["trustBoundary"], "untrusted_historical_matter_data",
                    "{list_out}"
                );
                let serialized_list = list_out.to_string();
                assert!(serialized_list.contains(&m1_id), "{list_out}");
                assert!(serialized_list.contains(&m2_id), "{list_out}");
                assert!(serialized_list.contains(&m3_id), "{list_out}");
                assert!(!serialized_list.contains(&foreign_id), "{list_out}");

                // 2. Positive: Worker reads historical Matter #1 by shorthand "#1" with spec & report,
                //    with credentials redacted and worktreePath stripped.
                let read_m1_env = call_mcp(
                    "matter_read",
                    json!({"matter_id": "#1", "include_spec": true, "include_report": true}),
                )
                .await;
                let read_m1 = &read_m1_env["output"];
                assert_eq!(read_m1["ok"], true, "{read_m1_env}");
                assert_eq!(read_m1["matterId"], m1_id, "{read_m1}");
                assert_eq!(read_m1["readOnlyReference"], true, "{read_m1}");
                assert_eq!(
                    read_m1["trustBoundary"], "untrusted_historical_matter_data",
                    "{read_m1}"
                );
                let spec_text = read_m1["specContent"].as_str().unwrap_or("");
                assert!(spec_text.contains("Historical spec body"), "{read_m1}");
                assert!(
                    !spec_text.contains("sk-ant-api03-secret1234567890abcdef1234567890"),
                    "secret must be redacted: {spec_text}"
                );
                let report_text = read_m1["reportContent"].as_str().unwrap_or("");
                assert!(report_text.contains("Historical report findings"), "{read_m1}");
                assert!(
                    !report_text.contains("ghp_abcdefghijklmnopqrstuvwxyz1234567890"),
                    "token must be redacted: {report_text}"
                );
                assert!(read_m1["latestRun"].get("worktreePath").is_none(), "{read_m1}");

                // 3. Positive: Worker omitting matter_id still reads its own bound Matter #2 & bound runId.
                let read_self_env = call_mcp("matter_read", json!({"include_spec": true})).await;
                let read_self = &read_self_env["output"];
                assert_eq!(read_self["ok"], true, "{read_self_env}");
                assert_eq!(read_self["matterId"], m2_id, "{read_self}");
                assert_eq!(read_self["runId"], worker_run_id, "{read_self}");

                // 4. Positive safety: Cancelled Matter #3 respects protected_history and withholds spec/events.
                let read_m3_env = call_mcp(
                    "matter_read",
                    json!({"matter_id": "#3", "include_spec": true, "include_report": true}),
                )
                .await;
                let read_m3 = &read_m3_env["output"];
                assert_eq!(read_m3["historyWithheld"], true, "{read_m3_env}");
                assert!(read_m3.get("specContent").is_none(), "{read_m3}");
                assert_eq!(read_m3["events"], json!([]), "{read_m3}");

                // 5. Negative: Foreign Bot B Matter read is rejected (NOT_FOUND / error).
                let foreign_env = call_mcp_raw(
                    "matter_read",
                    json!({"matter_id": foreign_id, "include_spec": true}),
                )
                .await;
                let foreign_failed = foreign_env["result"]["isError"] == true
                    || foreign_env["error"].is_object()
                    || foreign_env["result"]["content"][0]["text"]
                        .as_str()
                        .and_then(|t| serde_json::from_str::<Value>(t).ok())
                        .is_some_and(|v| v["status"] == "error" || v["ok"] != true);
                assert!(foreign_failed, "foreign Bot matter must be rejected: {foreign_env}");

                // 6. Negative: Worker cannot mutate #1 via matter_update or invoke Direct-only matter_dispatch.
                let bad_update = call_mcp_raw(
                    "matter_update",
                    json!({"matter_id": m1_id, "summary": "hijack"}),
                )
                .await;
                assert!(
                    bad_update["error"].is_object() || bad_update["result"]["isError"] == true,
                    "cross-matter update must be denied: {bad_update}"
                );
                let bad_dispatch = call_mcp_raw("matter_dispatch", json!({})).await;
                assert!(
                    bad_dispatch["error"].is_object() || bad_dispatch["result"]["isError"] == true,
                    "worker dispatch must be denied: {bad_dispatch}"
                );
            })
            .await;

        // Also directly verify ExternalControlProvider rejects cross-matter post/submit.
        let mut raw_provider = ExternalControlProvider {
            logical: None,
            workspace_id: scope_a.clone(),
            conversation_id: worker_cid.clone(),
            root: root_a.clone(),
            role: HarnessRole::Worker,
            matter_id: Some(m2_id.clone()),
            run_id: worker_run_id.into(),
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global: false,
            steward: None,
            matter_host: None,
            task_commit: None,
        };
        assert!(
            raw_provider
                .prepare(
                    MATTER_POST,
                    json!({"matterId": m1_id, "runId": worker_run_id, "operationId": "op-p", "kind": "progress", "body": "hijack"}),
                    &root_a,
                    home.path()
                )
                .is_err()
        );
        assert!(
            raw_provider
                .prepare(
                    MATTER_SUBMIT,
                    json!({"matterId": m1_id, "runId": worker_run_id, "operationId": "op-s", "shortSummary": "hijack"}),
                    &root_a,
                    home.path()
                )
                .is_err()
        );

        executor.finish().await.unwrap();
    }
}
