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
use peer_protocol::{ExecutionResourceScope, LocalAccessLevel};
use serde_json::{Value, json};
use std::{
    path::{Component, Path, PathBuf},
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
pub struct CodexApprovalBridge(
    Arc<Mutex<Option<Call>>>,
    bool,
    bool,
    Option<LocalAccessLevel>,
    Arc<Mutex<Option<PathBuf>>>,
);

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

    pub fn with_access(level: LocalAccessLevel) -> Self {
        Self(Arc::default(), false, false, Some(level), Arc::default())
    }

    pub(super) fn for_worker(level: Option<LocalAccessLevel>) -> Self {
        Self(Arc::default(), false, true, level, Arc::default())
    }

    pub(super) fn for_acp() -> Self {
        Self(Arc::default(), true, false, None, Arc::default())
    }

    pub(super) fn for_acp_worker() -> Self {
        Self(Arc::default(), true, true, None, Arc::default())
    }

    pub(super) fn attachment_root(&self) -> Option<PathBuf> {
        self.4.lock().ok().and_then(|slot| slot.clone())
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
        self.review_observed(harness, host, ticket, item, cancel, &mut |_| {})
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn review_observed(
        &self,
        harness: &mut CodexAppServerHarness,
        host: &mut DirectTurnToolExecutor<'_>,
        ticket: uuid::Uuid,
        item: Value,
        cancel: &CancellationToken,
        observe: &mut (dyn FnMut(CodexObservation) + Send),
    ) -> Result<Option<CodexObservation>, &'static str> {
        self.review_checked(harness, host, ticket, item, cancel, observe, &|_| !self.2)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn review_checked(
        &self,
        harness: &mut CodexAppServerHarness,
        host: &mut DirectTurnToolExecutor<'_>,
        ticket: uuid::Uuid,
        item: Value,
        cancel: &CancellationToken,
        observe: &mut (dyn FnMut(CodexObservation) + Send),
        current: &(dyn Fn(&Value) -> bool + Sync),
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
        if !current(&item) || !harness.direct_scope_covers(&item) {
            let reason = if item["command"].as_str().is_some_and(|cmd| {
                crate::harness::permissions::command_accesses_protected_resource(cmd)
            }) {
                "protected_command_denied"
            } else {
                "runtime_scope_mismatch"
            };
            harness.resolve_direct_ticket(ticket, false).await?;
            return Ok(Some(declined_codex_item_with_reason(item, reason)));
        }
        let call_id = if host.logical {
            harness.approval_identity(ticket, &item)?
        } else {
            id.clone()
        };
        let declined_snapshot = item.clone();
        let (mut admission, outcome) = self.stage(item.clone())?;
        let projection = host.projection_guard().map_err(|err| err.0)?;
        harness.set_review_in_flight(true);
        let effect = host.execute_with_id(
            call_id,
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
                    return result
                        .map(|_| Some(declined_codex_item(declined_snapshot)))
                        .map_err(|err| err.0);
                }
                allowed = &mut admission => {
                    if allowed.is_err() || projection.check().is_err() || cancel.is_cancelled() || !current(&declined_snapshot) {
                        harness.resolve_direct_ticket(ticket, false).await?;
                        return Ok(Some(declined_codex_item(declined_snapshot)));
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
                        return Err(harness.approval_gap("effect_ended"));
                    },
                    result = harness.drive(CodexOperation::Next) => result?,
                };
                match &observation {
                    CodexObservation::Item { completed: true, item } if item["id"] == id => break observation,
                    CodexObservation::Completed { .. } => return Err(harness.approval_gap("terminal_before_item")),
                    CodexObservation::Approval { ticket, .. } => {
                        harness.resolve_direct_ticket(*ticket, false).await?;
                    }
                    CodexObservation::Item{completed:true,item}
                        if self.2 && self.3==Some(LocalAccessLevel::AskBeforeLocal)
                        && matches!(item["type"].as_str(),Some("fileChange"|"commandExecution"))
                        && item["status"]!="declined" => return Err("runtime_approval_missing"),
                    _ => observe(observation),
                }
            };
            let CodexObservation::Item { item, .. } = &settled else { unreachable!() };
            let output = json!({
                "status": item["status"],
                "exitCode": item["exitCode"],
                "externalToolCallId": id,
            });
            let result = if item["status"] == "completed" {
                EffectOutcome {
                    status: "success",
                    output,
                    error: None,
                    input_diagnostic: None,
                    artifacts: Vec::new(),
                    ended: true,
                    materialization: None,
                    not_dispatched: false,
                }
            } else {
                EffectOutcome {
                    status: "error",
                    output,
                    error: Some("codex_tool_failed"),
                    input_diagnostic: None,
                    artifacts: Vec::new(),
                    ended: true,
                    materialization: None,
                    not_dispatched: false,
                }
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
        harness.set_review_in_flight(false);
        let flushed = harness.flush_pending_transcript();
        cleanup?;
        if wire.is_ok() {
            flushed?;
        }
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

    fn mount_attachment_reads(&mut self, root: &Path) {
        if let Ok(mut slot) = self.4.lock() {
            *slot = Some(root.to_path_buf());
        }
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
        let managed = self.2
            && (workspace.starts_with(home.join("goal-plans/worktrees"))
                || workspace == home.join("global-workspace"));
        let attachment_root = self.4.lock().ok().and_then(|slot| slot.clone());
        let (permission, scopes) = match capability {
            COMMAND => {
                let cmd_str = args["command"].as_str().unwrap_or_default();
                let allowed_cwd = command_cwd(workspace, &args)
                    .filter(|cwd| !cwd.starts_with(&home) || managed)
                    .or_else(|| {
                        is_readonly_inspection_command(cmd_str)
                            .then(|| readonly_command_cwd(&args, &home, managed))
                            .flatten()
                    });
                allowed_cwd.ok_or(CapabilityError("runtime_scope_mismatch"))?;
                if args["command"].as_str().is_some_and(|cmd| {
                    crate::providers::tool_security::command_accesses_protected_with_attachments(
                        cmd,
                        attachment_root.as_deref(),
                    )
                }) {
                    return Err(CapabilityError("protected_command_denied"));
                }
                (ProviderPermission::Shell, Vec::new())
            }
            FILE => {
                if args["type"] == "acpCommand" {
                    let cmd_str = args["command"].as_str().unwrap_or_default();
                    let allowed_cwd = command_cwd(workspace, &args)
                        .filter(|cwd| !cwd.starts_with(&home) || managed)
                        .or_else(|| {
                            is_readonly_inspection_command(cmd_str)
                                .then(|| readonly_command_cwd(&args, &home, managed))
                                .flatten()
                        });
                    allowed_cwd.ok_or(CapabilityError("runtime_scope_mismatch"))?;
                    if args["command"].as_str().is_some_and(|cmd| {
                        crate::providers::tool_security::command_accesses_protected_with_attachments(
                            cmd,
                            attachment_root.as_deref(),
                        )
                    }) {
                        return Err(CapabilityError("protected_command_denied"));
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
                    let scopes = file_scopes(workspace, &args)
                        .filter(|scopes| {
                            !scopes.iter().any(|scope| {
                                matches!(scope, ExecutionResourceScope::File { path }
                                if (Path::new(path).starts_with(&home) && !managed)
                                    || attachment_root
                                        .as_deref()
                                        .is_some_and(|root| Path::new(path).starts_with(root)))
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
            acp: self.1,
            policy: self.3,
        }))
    }
}

struct CodexEffect {
    call: Call,
    permission: ProviderPermission,
    scopes: Vec<ExecutionResourceScope>,
    admission: Option<EffectAdmission>,
    acp: bool,
    policy: Option<LocalAccessLevel>,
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
        if self.acp {
            return true;
        }
        match self.policy {
            Some(LocalAccessLevel::FullLocal) => false,
            Some(LocalAccessLevel::SessionLocal) => {
                self.permission != ProviderPermission::FileWrite
            }
            Some(LocalAccessLevel::AskBeforeLocal | LocalAccessLevel::RestrictedLocal) => true,
            // Defer to the conversation host's live LocalAccessLevel policy evaluation:
            // FullLocal auto-approves legal non-protected FileWrite & Shell, SessionLocal
            // auto-approves workspace FileWrite and asks for Shell, AskBeforeLocal prompts.
            None => false,
        }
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

fn declined_codex_item(item: Value) -> CodexObservation {
    declined_codex_item_with_reason(item, "runtime_scope_mismatch")
}

fn declined_codex_item_with_reason(mut item: Value, reason_code: &'static str) -> CodexObservation {
    if let Some(obj) = item.as_object_mut() {
        obj.insert("status".into(), json!("declined"));
        obj.insert("reasonCode".into(), json!(reason_code));
    }
    CodexObservation::Item {
        completed: true,
        item,
    }
}

pub(super) fn is_readonly_inspection_command(command: &str) -> bool {
    if crate::input_diagnostic::shell::validate_command(command).is_err()
        || super::permissions::command_accesses_protected_resource(command)
    {
        return false;
    }
    let Some(batch) = crate::providers::shell::diagnostic::commands(command) else {
        return false;
    };
    if batch.is_empty() {
        return false;
    }
    batch.iter().all(|argv| {
        let Some(prog) = argv.first().map(String::as_str) else {
            return false;
        };
        match prog {
            "rg" | "grep" | "cat" | "head" | "tail" | "wc" | "ls" | "find" | "stat" | "pwd" => true,
            "sed" => {
                argv.iter().any(|a| a == "-n")
                    && !argv.iter().any(|a| {
                        a == "-i"
                            || a.starts_with("-i")
                            || a == "--in-place"
                            || a.starts_with("--in-place=")
                    })
            }
            "git" => {
                let mut rest = argv.iter().skip(1).peekable();
                while let Some(arg) = rest.peek().copied() {
                    if arg == "-C" || arg == "--no-pager" {
                        rest.next();
                        if arg == "-C" {
                            rest.next();
                        }
                    } else {
                        break;
                    }
                }
                let Some(sub) = rest.next().map(String::as_str) else {
                    return false;
                };
                matches!(
                    sub,
                    "status" | "log" | "diff" | "show" | "rev-parse" | "ls-files" | "branch"
                ) && !rest.any(|a| {
                    a == "--output"
                        || a.starts_with("--output=")
                        || a == "-D"
                        || a == "-d"
                        || a == "-m"
                        || a == "-M"
                        || a == "--delete"
                        || a == "--move"
                        || a == "--force"
                        || a == "-f"
                        || a == "--ext-diff"
                        || a == "--exec-path"
                        || a.starts_with("--exec-path=")
                })
            }
            _ => false,
        }
    })
}

pub(super) fn readonly_command_cwd<'a>(
    args: &'a Value,
    home: &Path,
    managed: bool,
) -> Option<&'a Path> {
    let cwd = Path::new(args["cwd"].as_str()?);
    if !cwd.is_absolute() || !cwd.is_dir() {
        return None;
    }
    let canonical = cwd.canonicalize().ok()?;
    if canonical.as_path() != cwd {
        return None;
    }
    if (canonical.starts_with(home) && !managed)
        || super::permissions::protected_runtime_path(&canonical)
    {
        return None;
    }
    Some(cwd)
}

pub(super) fn command_cwd<'a>(workspace: &Path, item: &'a Value) -> Option<&'a Path> {
    let cwd = Path::new(item["cwd"].as_str()?);
    workspace_relative(workspace, cwd)?;
    (cwd.is_dir() && cwd.canonicalize().ok()?.as_path() == cwd).then_some(cwd)
}

fn workspace_relative<'a>(workspace: &Path, path: &'a Path) -> Option<&'a Path> {
    let relative = path.strip_prefix(workspace).ok()?;
    (relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
        && !super::permissions::protected_runtime_path(relative))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_and_home() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let home = root.join("peer-home");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(&home).unwrap();
        (dir, workspace, home)
    }

    #[test]
    fn codex_requires_once_approval_tracks_access_level_and_blocks_protected_resources() {
        let (_dir, workspace, home) = workspace_and_home();
        let file_item = json!({
            "id": "fc-1",
            "type": "fileChange",
            "changes": [{"path": "notes.txt", "kind": {"type": "add"}}],
        });
        let cmd_item = json!({
            "id": "cmd-1",
            "type": "commandExecution",
            "cwd": workspace,
            "command": "cargo test",
        });

        for (level, file_once, cmd_once) in [
            (LocalAccessLevel::FullLocal, false, false),
            (LocalAccessLevel::SessionLocal, false, true),
            (LocalAccessLevel::AskBeforeLocal, true, true),
            (LocalAccessLevel::RestrictedLocal, true, true),
        ] {
            let mut bridge = CodexApprovalBridge::with_access(level);
            let _channels = bridge.stage(file_item.clone()).unwrap();
            let file_effect = bridge
                .prepare(FILE, file_item.clone(), &workspace, &home)
                .unwrap();
            assert_eq!(
                file_effect.requires_once_approval(),
                file_once,
                "{level:?} fileChange"
            );

            let _channels = bridge.stage(cmd_item.clone()).unwrap();
            let cmd_effect = bridge
                .prepare(COMMAND, cmd_item.clone(), &workspace, &home)
                .unwrap();
            assert_eq!(
                cmd_effect.requires_once_approval(),
                cmd_once,
                "{level:?} commandExecution"
            );
        }

        // Protected files and commands remain denied even in FullLocal.
        for protected_path in [
            ".env",
            ".ssh/id_rsa",
            ".aws/credentials",
            ".peer-agent/vault.json",
            "credentials.json",
        ] {
            if let Some(parent) = workspace.join(protected_path).parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            let item = json!({
                "id": "fc-prot",
                "type": "fileChange",
                "changes": [{"path": protected_path, "kind": {"type": "add"}}],
            });
            let mut bridge = CodexApprovalBridge::with_access(LocalAccessLevel::FullLocal);
            let _channels = bridge.stage(item.clone()).unwrap();
            assert!(
                bridge.prepare(FILE, item, &workspace, &home).is_err(),
                "protected path must be rejected: {protected_path}"
            );
        }

        for protected_cmd in [
            "cat .env",
            "cat ~/.ssh/id_rsa",
            "cat ~/.aws/credentials",
            "cat ~/.peer-agent/credentials.json",
            "echo sk-1234567890abcdefghijklmnop",
        ] {
            let item = json!({
                "id": "cmd-prot",
                "type": "commandExecution",
                "cwd": workspace,
                "command": protected_cmd,
            });
            let mut bridge = CodexApprovalBridge::with_access(LocalAccessLevel::FullLocal);
            let _channels = bridge.stage(item.clone()).unwrap();
            assert!(
                bridge.prepare(COMMAND, item, &workspace, &home).is_err(),
                "protected command must be rejected: {protected_cmd}"
            );
        }

        // Managed Codex workers inside home/goal-plans/worktrees keep both FileWrite and Shell.
        let worktree = home.join("goal-plans/worktrees/plan-1");
        std::fs::create_dir_all(&worktree).unwrap();
        let wt_cmd = json!({
            "id": "wt-cmd",
            "type": "commandExecution",
            "cwd": worktree,
            "command": "git status --short",
        });
        let wt_file = json!({
            "id": "wt-file",
            "type": "fileChange",
            "changes": [{"path": "report.md", "kind": {"type": "add"}}],
        });
        let mut worker_bridge = CodexApprovalBridge::for_worker(Some(LocalAccessLevel::FullLocal));
        let _channels = worker_bridge.stage(wt_cmd.clone()).unwrap();
        let effect = worker_bridge
            .prepare(COMMAND, wt_cmd, &worktree, &home)
            .unwrap();
        assert!(!effect.requires_once_approval());
        let _channels = worker_bridge.stage(wt_file.clone()).unwrap();
        let effect = worker_bridge
            .prepare(FILE, wt_file, &worktree, &home)
            .unwrap();
        assert!(!effect.requires_once_approval());
    }

    #[test]
    fn codex_approval_bridge_allows_read_only_attachment_commands_and_blocks_mutations() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let home = root.join(".peer-agent");
        let att_dir = home
            .join("project-runtime/ws-codex/attachment-files")
            .join("a".repeat(64));
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&att_dir).unwrap();
        let video = att_dir.join("wzths.mp4");
        std::fs::write(&video, b"mp4").unwrap();

        let att_root =
            crate::providers::canonical_attachment_files_root(&home, "ws-codex").unwrap();
        let mut bridge = CodexApprovalBridge::with_access(LocalAccessLevel::FullLocal);
        bridge.mount_attachment_reads(&att_root);

        let inspect = json!({
            "id": "cmd-inspect",
            "type": "commandExecution",
            "cwd": workspace,
            "command": format!("ffprobe '{}'", video.display()),
        });
        let _ch = bridge.stage(inspect.clone()).unwrap();
        assert!(bridge.prepare(COMMAND, inspect, &workspace, &home).is_ok());

        for bad in [
            format!("rm '{}'", video.display()),
            format!("echo x > '{}'", video.display()),
            format!(
                "cat '{}/../../../credentials.vault.json'",
                att_root.display()
            ),
        ] {
            let item = json!({
                "id": "cmd-bad",
                "type": "commandExecution",
                "cwd": workspace,
                "command": bad,
            });
            let _ch = bridge.stage(item.clone()).unwrap();
            assert!(
                bridge.prepare(COMMAND, item, &workspace, &home).is_err(),
                "mutating/traversal command must be rejected: {bad}"
            );
        }

        // Even a managed Codex worker must never edit files inside attachment-files.
        let mut worker_bridge = CodexApprovalBridge::for_worker(Some(LocalAccessLevel::FullLocal));
        worker_bridge.mount_attachment_reads(&att_root);
        let worktree = home.join("goal-plans/worktrees/plan-1");
        std::fs::create_dir_all(&worktree).unwrap();
        let edit_att = json!({
            "id": "file-bad",
            "type": "fileChange",
            "changes": [{"path": video.to_string_lossy(), "kind": "update"}],
        });
        let _ch = worker_bridge.stage(edit_att.clone()).unwrap();
        assert!(
            worker_bridge
                .prepare(FILE, edit_att, &worktree, &home)
                .is_err(),
            "codex worker fileChange targeting attachment-files must be rejected"
        );
    }
}
