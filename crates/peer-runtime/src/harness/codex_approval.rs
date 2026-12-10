//! Codex owns the execution. The Peer provider owns the live approval and
//! reports only the matching upstream item outcome.
use super::HarnessRuntime;
use super::codex::{CodexAppServerHarness, CodexObservation, CodexOperation};
use crate::{
    CancellationToken,
    capability::{CapabilityError, ProviderPermission},
    conversation_host::DirectTurnToolExecutor,
    model::ModelToolCall,
    providers::{
        CapabilityProvider, EffectAdmission, EffectFuture, EffectOutcome, PreparedEffect,
        ProviderCall,
    },
};
use peer_protocol::ExecutionResourceScope;
use serde_json::{Value, json};
use std::{
    path::{Component, Path},
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;

const COMMAND: &str = "local.shell.exec";
const FILE: &str = "local.file.edit";
const COMMAND_ALIAS: &str = "codex_review_command";
const FILE_ALIAS: &str = "codex_review_file_change";
pub(super) const ACP_FILE_ALIAS: &str = "acp_review_file_change";
pub(super) const ACP_ACCESS_ALIAS: &str = "acp_review_access";

#[derive(Clone, Default)]
pub struct CodexApprovalBridge(Arc<Mutex<Option<Call>>>, bool, bool);

type ApprovalChannels = (oneshot::Receiver<()>, oneshot::Sender<EffectOutcome>);

struct Call {
    item: Value,
    admitted: oneshot::Sender<()>,
    settlement: oneshot::Receiver<EffectOutcome>,
}

impl CodexApprovalBridge {
    pub fn capabilities() -> [String; 2] {
        [COMMAND.into(), FILE.into()]
    }

    pub(super) fn for_acp() -> Self {
        Self(Arc::default(), true, false)
    }

    pub(super) fn for_acp_worker() -> Self {
        Self(Arc::default(), true, true)
    }

    pub(super) fn stage(&self, item: Value) -> Result<ApprovalChannels, &'static str> {
        let (allowed, admission) = oneshot::channel();
        let (outcome, settlement) = oneshot::channel();
        let mut staged = self.0.lock().map_err(|_| "runtime_approval_unavailable")?;
        if staged.is_some() {
            return Err("runtime_approval_interleaved");
        }
        *staged = Some(Call {
            item,
            admitted: allowed,
            settlement,
        });
        Ok((admission, outcome))
    }

    pub(super) fn clear(&self) {
        if let Ok(mut staged) = self.0.lock() {
            staged.take();
        }
    }

    pub async fn review(
        &self,
        harness: &mut CodexAppServerHarness,
        host: &mut DirectTurnToolExecutor<'_>,
        ticket: uuid::Uuid,
        item: Value,
        cancel: &CancellationToken,
    ) -> Result<Option<CodexObservation>, &'static str> {
        let alias = if item["type"] == "fileChange" {
            FILE_ALIAS
        } else {
            COMMAND_ALIAS
        };
        let id = item["id"]
            .as_str()
            .ok_or("runtime_approval_missing")?
            .to_owned();
        if !harness.direct_scope_covers(&item) {
            harness.resolve_direct_ticket(ticket, false).await?;
            return Ok(None);
        }
        let (mut admission, outcome) = self.stage(item.clone())?;
        let projection = host.projection_guard().map_err(|err| err.0)?;
        let effect = host.execute_with_id(
            id.clone(),
            ModelToolCall {
                name: alias.into(),
                arguments: item,
                native_chat: None,
            },
        );
        tokio::pin!(effect);
        let deadline = harness
            .direct_approval_deadline()
            .ok_or("runtime_approval_missing")?;
        let mut effect_ended = false;
        let wire = async {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    let _ = tokio::time::timeout(std::time::Duration::from_millis(20),
                        harness.resolve_direct_ticket(ticket, false)).await;
                    return Err("CANCELLED");
                }
                _ = tokio::time::sleep_until(deadline.into()) => { harness.resolve_direct_ticket(ticket, false).await?; return Err("runtime_approval_expired"); }
                result = &mut effect => {
                    effect_ended = true;
                    harness.resolve_direct_ticket(ticket, false).await?;
                    return result.map(|_| None).map_err(|err| err.0);
                }
                allowed = &mut admission => {
                    if allowed.is_err() || projection.check().is_err() {
                        harness.resolve_direct_ticket(ticket, false).await?;
                        return Ok(None);
                    }
                }
                error = harness.wait_during_direct_approval() => {
                    let _ = harness.resolve_direct_ticket(ticket, false).await;
                    return Err(error);
                }
            }
            harness.resolve_direct_ticket(ticket, true).await?;
            let settled = loop {
                let observation = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err("CANCELLED"),
                    result = &mut effect => {
                        effect_ended = true;
                        result.map_err(|err| err.0)?;
                        return Err("runtime_attempt_effect_unknown");
                    },
                    result = harness.drive(CodexOperation::Next) => result?,
                };
                match &observation {
                    CodexObservation::Item { completed: true, item } if item["id"] == id => break observation,
                    CodexObservation::Completed { .. } => return Err("runtime_attempt_effect_unknown"),
                    CodexObservation::Approval { ticket, .. } => {
                        harness.resolve_direct_ticket(*ticket, false).await?;
                    }
                    _ => {}
                }
            };
            let CodexObservation::Item { item, .. } = &settled else { unreachable!() };
            let result = if item["status"] == "completed" {
                EffectOutcome {
                    status: "success", output: json!({"status":item["status"],"exitCode":item["exitCode"]}),
                    error: None, input_diagnostic: None, artifacts: Vec::new(),
                    ended: true, materialization: None, not_dispatched: false,
                }
            } else {
                EffectOutcome::failed("codex_tool_failed")
            };
            let _ = outcome.send(result);
            Ok(Some(settled))
        }.await;
        let stop = wire.is_err();
        if stop {
            // An already-sent approval keeps its journaled unknown outcome
            // when the wire disappears before a settlement.
            self.clear();
            cancel.cancel();
        }
        let (cleanup, ()) = tokio::join!(
            async {
                if stop {
                    harness.cancel_turn().await
                } else {
                    Ok(())
                }
            },
            async {
                if !effect_ended {
                    let _ = effect.await;
                }
            },
        );
        self.clear();
        cleanup?;
        wire
    }
}

impl CapabilityProvider for CodexApprovalBridge {
    fn manifests(&self) -> Vec<(String, Value)> {
        let entries: &[_] = if self.1 {
            &[
                (ACP_FILE_ALIAS, FILE, "Review ACP file change"),
                (ACP_ACCESS_ALIAS, FILE, "Review ACP tool access"),
            ]
        } else {
            &[
                (COMMAND_ALIAS, COMMAND, "Review Codex command"),
                (FILE_ALIAS, FILE, "Review Codex file change"),
            ]
        };
        entries.iter().copied().map(|(alias, capability, label)| (alias.into(), json!({
                "capabilityId":capability,"displayName":label,"description":label,
                "riskLevel":"L2_local_write","modeScopes":["chat"],"inputSchema":{"type":"object"},
            }))).collect()
    }

    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, CapabilityError> {
        let call = self
            .0
            .lock()
            .map_err(|_| CapabilityError("runtime_approval_unavailable"))?
            .take()
            .filter(|call| call.item == args)
            .ok_or(CapabilityError("runtime_approval_missing"))?;
        let home = home
            .canonicalize()
            .map_err(|_| CapabilityError("runtime_scope_mismatch"))?;
        let (permission, scopes) = match capability {
            COMMAND => {
                command_cwd(workspace, &args)
                    .filter(|cwd| !cwd.starts_with(&home))
                    .ok_or(CapabilityError("runtime_scope_mismatch"))?;
                (ProviderPermission::Shell, Vec::new())
            }
            FILE => {
                if args["type"] == "acpCommand" {
                    command_cwd(workspace, &args)
                        .filter(|cwd| !cwd.starts_with(&home))
                        .ok_or(CapabilityError("runtime_scope_mismatch"))?;
                    if args["command"]
                        .as_str()
                        .is_some_and(crate::manifest::contains_secret)
                    {
                        return Err(CapabilityError("runtime_scope_mismatch"));
                    }
                    (ProviderPermission::Shell, Vec::new())
                } else if args["type"] == "acpAccess" {
                    let permission = match args["permission"].as_str() {
                        Some("read") => ProviderPermission::Read,
                        Some("mcp") => ProviderPermission::Mcp,
                        Some("fetch") | Some("external") => ProviderPermission::External,
                        _ => return Err(CapabilityError("tool_not_projected")),
                    };
                    (permission, Vec::new())
                } else {
                    let managed =
                        self.2 && workspace.starts_with(home.join("goal-plans/worktrees"));
                    let scopes = file_scopes(workspace, &args)
                        .filter(|scopes| {
                            !scopes.iter().any(|scope| {
                                matches!(scope, ExecutionResourceScope::File { path }
                                if Path::new(path).starts_with(&home) && !managed)
                            })
                        })
                        .ok_or(CapabilityError("runtime_scope_mismatch"))?;
                    (ProviderPermission::FileWrite, scopes)
                }
            }
            _ => return Err(CapabilityError("tool_not_projected")),
        };
        Ok(Box::new(CodexEffect {
            call,
            permission,
            scopes,
            admission: None,
        }))
    }
}

struct CodexEffect {
    call: Call,
    permission: ProviderPermission,
    scopes: Vec<ExecutionResourceScope>,
    admission: Option<EffectAdmission>,
}

impl PreparedEffect for CodexEffect {
    fn args(&self) -> &Value {
        &self.call.item
    }
    fn working_directory(&self) -> Option<&Path> {
        self.call.item["cwd"].as_str().map(Path::new)
    }
    fn permission(&self) -> ProviderPermission {
        self.permission
    }
    fn requires_once_approval(&self) -> bool {
        true
    }
    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, CapabilityError> {
        Ok(self.scopes.clone())
    }
    fn admission(&mut self, admission: EffectAdmission) {
        self.admission = Some(admission);
    }
    fn start(
        self: Box<Self>,
        _: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, CapabilityError> {
        let gate = self
            .admission
            .ok_or(CapabilityError("runtime_approval_unavailable"))?;
        let Call {
            admitted,
            settlement,
            ..
        } = self.call;
        Ok(Box::pin(async move {
            if let Err(error) = gate.check().await {
                return EffectOutcome::not_dispatched(error.0);
            }
            if admitted.send(()).is_err() {
                return EffectOutcome::not_dispatched("runtime_approval_expired");
            }
            tokio::select! {
                _ = cancel.cancelled() => EffectOutcome::failed("execution_outcome_unknown"),
                result = settlement => result.unwrap_or_else(|_| EffectOutcome::failed("execution_outcome_unknown")),
            }
        }))
    }
}

pub(super) fn command_cwd<'a>(workspace: &Path, item: &'a Value) -> Option<&'a Path> {
    let cwd = Path::new(item["cwd"].as_str()?);
    workspace_relative(workspace, cwd)?;
    (cwd.is_dir() && cwd.canonicalize().ok()?.as_path() == cwd).then_some(cwd)
}

fn workspace_relative<'a>(workspace: &Path, path: &'a Path) -> Option<&'a Path> {
    let relative = path.strip_prefix(workspace).ok()?;
    relative
        .components()
        .all(|c| matches!(c, Component::Normal(name) if !name.eq_ignore_ascii_case(".git")))
        .then_some(relative)
}

pub(super) fn file_scopes(workspace: &Path, item: &Value) -> Option<Vec<ExecutionResourceScope>> {
    let changes = item["changes"]
        .as_array()
        .filter(|c| !c.is_empty() && c.len() <= 32)?;
    let mut scopes = Vec::with_capacity(changes.len());
    for change in changes {
        // A move also affects its destination. Require two separately
        // described and verifiable changes instead of accepting a hidden path.
        if !matches!(
            change["kind"]["type"].as_str(),
            Some("add" | "delete" | "update")
        ) || !change["kind"]["move_path"].is_null()
            || !change["kind"]["movePath"].is_null()
        {
            return None;
        }
        let path = workspace.join(change["path"].as_str()?);
        if workspace_relative(workspace, &path)?.as_os_str().is_empty() {
            return None;
        }
        let parent = path.parent()?;
        if parent.canonicalize().ok()?.as_path() != parent {
            return None;
        }
        match path.symlink_metadata() {
            Ok(meta) if regular_file(&meta) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return None,
        }
        scopes.push(ExecutionResourceScope::File {
            path: path.to_str()?.into(),
        });
    }
    Some(scopes)
}

fn regular_file(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.is_file() && meta.nlink() == 1
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
}
