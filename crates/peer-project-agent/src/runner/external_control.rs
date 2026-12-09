//! Core adapter for the capabilities offered to a scoped external turn.
use crate::{ProjectError, matter::MatterService, memory};
use peer_protocol::{ExecutionResourceScope, memory::MemoryScopeKey};
use peer_runtime::{
    CancellationToken,
    capability::{CapabilityError, ProviderPermission},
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
const MATTER_READ: &str = "local.peer_control.matter_read";
const MATTER_POST: &str = "local.peer_control.matter_post";
const MATTER_SUBMIT: &str = "local.peer_control.matter_submit";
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

#[derive(Clone)]
pub(crate) struct ExternalControlProvider {
    pub workspace_id: String,
    pub conversation_id: String,
    pub root: PathBuf,
    pub matter_id: Option<String>,
    pub run_id: String,
    pub is_global: bool,
    pub steward: Option<GlobalSteward>,
}

impl CapabilityProvider for ExternalControlProvider {
    fn manifests(&self) -> Vec<(String, Value)> {
        [
            ("peer_control_workspace_read", WORKSPACE),
            ("peer_control_memory_read", READ),
            ("peer_control_memory_propose", PROPOSE),
            ("peer_control_matter_progress", PROGRESS),
            ("peer_control_matter_read", MATTER_READ),
            ("peer_control_matter_post", MATTER_POST),
            ("peer_control_matter_submit", MATTER_SUBMIT),
            ("peer_control_global_bots_list", GLOBAL_LIST),
            ("peer_control_global_bot_inspect", GLOBAL_INSPECT),
            ("peer_control_global_bot_create", GLOBAL_CREATE),
            ("peer_control_inter_bot_mail", MAIL),
            ("peer_control_routine_manage", ROUTINE),
        ].into_iter().map(|(name, id)| (name.into(), json!({
            "capabilityId":id,"displayName":name,"description":"Peer control for the active external attempt.",
            "sideEffectLevel":if matches!(id, WORKSPACE | READ | MATTER_READ | GLOBAL_LIST | GLOBAL_INSPECT) {"L1"} else {"L2"},
            "modeScopes":["project_agent"],"inputSchema":{"type":"object"},
        }))).collect()
    }

    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, CapabilityError> {
        if self.root != workspace {
            return Err(CapabilityError("runtime_scope_mismatch"));
        }
        if capability == WORKSPACE {
            let relative = args["path"]
                .as_str()
                .ok_or(CapabilityError("tool_arguments_invalid"))?;
            let joined = workspace.join(relative);
            let canonical = joined
                .canonicalize()
                .map_err(|_| CapabilityError("file_unavailable"))?;
            if !canonical.starts_with(workspace)
                || canonical != joined
                || canonical.starts_with(home)
                    && !workspace.starts_with(home.join("goal-plans/worktrees"))
            {
                return Err(CapabilityError("runtime_scope_mismatch"));
            }
            // Reuse the native read effect, including its second check on the
            // opened file and its protected resource admission.
            let mut providers = ProviderRegistry::for_project_agent();
            let allow = ["local.file.read".to_owned()];
            let projection = providers.project_for_mode(RuntimeMode::ProjectAgent, Some(&allow))?;
            return providers.prepare(
                &projection,
                "read_file",
                json!({"path":relative,"start_line":1,"end_line":200}),
                workspace,
                home,
            );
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
            MATTER_READ if self.bound_matter(&args) && self.run_matches(&args) => {
                Effect::MatterRead
            }
            MATTER_POST if self.bound_matter(&args) && self.bound_run(&args) => Effect::MatterPost,
            MATTER_SUBMIT if self.bound_matter(&args) && self.bound_run(&args) => {
                Effect::MatterSubmit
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
    MatterRead,
    MatterPost,
    MatterSubmit,
    Mail,
}

impl ExternalControlProvider {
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
        if matches!(self.kind, Effect::Read | Effect::MatterRead) {
            ProviderPermission::Read
        } else {
            ProviderPermission::ProjectControl
        }
    }
    fn requires_scoped_approval(&self) -> bool {
        matches!(self.kind, Effect::Mail)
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
                Err(error) => EffectOutcome::failed(error.code),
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
            Effect::MatterRead => {
                let matter = self.bound()?;
                MatterService::new(&self.home)
                    .matter_read(workspace, &self.args)
                    .map_err(|error| ProjectError::code(error_code(&error)))
                    .map(|mut value| {
                        value["matterId"] = json!(matter);
                        value["runId"] = json!(self.host.run_id);
                        value
                    })
            }
            Effect::MatterPost => {
                self.bound()?;
                let mut args = self.args.clone();
                args["authorRole"] = json!("worker");
                MatterService::new(&self.home)
                    .matter_post(workspace, &args, "worker")
                    .map_err(|error| ProjectError::code(error_code(&error)))
            }
            Effect::MatterSubmit => {
                self.bound()?;
                MatterService::new(&self.home)
                    .matter_submit(workspace, &self.args, false)
                    .map_err(|error| ProjectError::code(error_code(&error)))
            }
        }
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

fn error_code(error: &crate::matter::MatterError) -> &'static str {
    match error {
        crate::matter::MatterError::Rejected(code) => code,
        crate::matter::MatterError::Store(
            peer_store::matter::MatterStoreError::OperationConflict,
        ) => "OPERATION_CONFLICT",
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
        let run = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(dir.path())
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        run(&["init"]);
        run(&["config", "user.email", "dev@example.com"]);
        run(&["config", "user.name", "Dev"]);
        std::fs::write(dir.path().join("note.txt"), "one\n").unwrap();
        run(&["add", "note.txt"]);
        run(&["commit", "-m", "base"]);
        let base = String::from_utf8(
            Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        std::fs::write(dir.path().join("note.txt"), "one\ntwo\n").unwrap();
        run(&["add", "note.txt"]);
        run(&["commit", "-m", "edit"]);
        (dir, base.trim().to_owned())
    }

    #[test]
    fn external_submit_uses_the_session_run_and_collects_the_git_diff() {
        let home = tempfile::tempdir().unwrap();
        let (repo, base) = git_change();
        let service = MatterService::new(home.path());
        let opened = service
            .matter_dispatch(
                SCOPE,
                &json!({
                    "operationId": "op-ext",
                    "title": "External",
                    "goal": "Collect the diff.",
                    "doneMeans": ["The diff is real."],
                    "specBody": "Specification.\n",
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
        )
        .unwrap();
        let provider = ExternalControlProvider {
            workspace_id: SCOPE.into(),
            conversation_id: "conv-ext".into(),
            root: repo.path().to_owned(),
            matter_id: Some(matter.to_owned()),
            run_id: session.to_owned(),
            is_global: false,
            steward: None,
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
                    "specBody": "Specification.\n",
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
        let main = global.profile.agent_conversation_id.clone().unwrap();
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
            workspace_id: global.workspace_id.clone(),
            conversation_id: main,
            root: root.clone(),
            matter_id: None,
            run_id: "run-global".into(),
            is_global: true,
            steward: Some(steward),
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
        let main = global.profile.agent_conversation_id.clone().unwrap();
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
            workspace_id: global.workspace_id.clone(),
            conversation_id: main.clone(),
            root: sandbox.clone(),
            matter_id: None,
            run_id: "run-global".into(),
            is_global: true,
            steward: Some(steward),
        };
        let runtime = NativeConversationRuntime::new(
            home.path(),
            crate::verifier::delegated_access(home.path(), &global.workspace_id).unwrap(),
        );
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
        assert_eq!(scope.result["error"]["code"], "runtime_scope_mismatch");
        assert!(prompts.lock().unwrap().is_empty());
        assert_eq!(bots(), before);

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
}
