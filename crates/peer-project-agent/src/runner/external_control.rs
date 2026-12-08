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
use std::path::{Path, PathBuf};

const WORKSPACE: &str = "local.peer_control.workspace_read";
const READ: &str = "local.peer_control.memory_read";
const PROPOSE: &str = "local.peer_control.memory_propose";
const PROGRESS: &str = "local.peer_control.matter_progress";
const MATTER_READ: &str = "local.peer_control.matter_read";
const MATTER_POST: &str = "local.peer_control.matter_post";
const MATTER_SUBMIT: &str = "local.peer_control.matter_submit";

#[derive(Clone)]
pub(crate) struct ExternalControlProvider {
    pub workspace_id: String,
    pub conversation_id: String,
    pub root: PathBuf,
    pub matter_id: Option<String>,
    pub run_id: String,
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
        ].into_iter().map(|(name, id)| (name.into(), json!({
            "capabilityId":id,"displayName":name,"description":"Peer control for the active external attempt.",
            "sideEffectLevel":if matches!(id, WORKSPACE | READ | MATTER_READ) {"L1"} else {"L2"},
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
        let kind = match capability {
            READ if args["query"].is_string() => Effect::Read,
            PROPOSE
                if args["source"]["kind"] == "untrusted_external_agent"
                    && args["candidate"].is_string() =>
            {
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
                let rows = memory::search::published(
                    &self.home,
                    &self.host.root,
                    &policy,
                    query()?,
                    5,
                    true,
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
                let scope = MemoryScopeKey::project(workspace)
                    .map_err(|_| ProjectError::code("runtime_scope_mismatch"))?;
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
    use peer_runtime::CancellationToken;
    use peer_runtime::providers::ProviderCall;
    use std::process::Command;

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
}
