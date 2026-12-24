use super::*;
use crate::harness::cli_resolve::{resolve_program_in_path, resolve_toolchain_path};
use crate::input_diagnostic::{
    InputDiagnostic,
    shell::{
        COMMAND_MISSING, COMMAND_NOT_STRING, CWD_NOT_STRING, CWD_UNAVAILABLE, INVALID_BACKGROUND,
        INVALID_TIMEOUT, TIMEOUT_DETAIL, validate_command,
    },
};
use crate::recorder::stop_owned_group;
use peer_store::ShellArtifacts;
use std::{process::Stdio, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_TIMEOUT_MS: u64 = 600_000;
fn shell_timeout(args: &Value) -> Result<Duration, InputDiagnostic> {
    let Some(value) = args.get("timeoutMs").filter(|value| !value.is_null()) else {
        return Ok(Duration::from_millis(DEFAULT_TIMEOUT_MS));
    };
    // JSON Schema integer includes integral JSON numbers written as 1.0 or 1e0.
    let millis = value
        .as_f64()
        .filter(|n| (1.0..=MAX_TIMEOUT_MS as f64).contains(n) && n.fract() == 0.0)
        .ok_or(INVALID_TIMEOUT)?;
    Ok(Duration::from_millis(millis as u64))
}
pub(crate) mod diagnostic;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod foreground;
mod scoped;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod session;
pub(super) struct ShellProvider {
    diagnostics_only: bool,
    background: bool,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    foreground: Option<foreground::ForegroundShell>,
}
impl ShellProvider {
    pub(super) fn new(mode: ShellHostMode) -> Self {
        Self {
            diagnostics_only: matches!(mode, ShellHostMode::ReadOnlyConversation),
            background: !matches!(
                mode,
                ShellHostMode::OneShot | ShellHostMode::ReadOnlyConversation
            ),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            foreground: (!matches!(mode, ShellHostMode::OneShot))
                .then(foreground::ForegroundShell::new),
        }
    }
}
struct ShellEffect {
    diagnostic: Option<diagnostic::PreparedRead>,
    readonly_kernel: Option<peer_sandbox::sandbox::readonly_kernel::ReadOnlyExecRequest>,
    readonly_kernel_fallback: Option<peer_sandbox::sandbox::SandboxLimitation>,
    diagnostic_facts: Option<Value>,
    args: Value,
    cwd: PathBuf,
    command: String,
    background: bool,
    timeout: Duration,
    handle: String,
    home: PathBuf,
    risk: HostShellRisk,
    scoped: Option<scoped::ScopedCommand>,
    port: Option<EffectAdmission>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    foreground: Option<(foreground::ForegroundShell, foreground::ShellScope)>,
}

fn resolve_git_common_dir(cwd: &Path, workspace: &Path) -> Option<PathBuf> {
    for start in [cwd, workspace] {
        let mut cursor = Some(start);
        while let Some(dir) = cursor {
            let dot_git = dir.join(".git");
            if dot_git.is_dir() {
                return dot_git.canonicalize().ok();
            }
            if dot_git.is_file()
                && let Ok(text) = std::fs::read_to_string(&dot_git)
                && let Some(raw) = text.trim().strip_prefix("gitdir:")
            {
                let gitdir = {
                    let p = PathBuf::from(raw.trim());
                    if p.is_absolute() { p } else { dir.join(p) }
                };
                if let Ok(canon_gitdir) = gitdir.canonicalize() {
                    let commondir_file = canon_gitdir.join("commondir");
                    if commondir_file.is_file()
                        && let Ok(rel) = std::fs::read_to_string(&commondir_file)
                        && let Ok(common) = canon_gitdir.join(rel.trim()).canonicalize()
                    {
                        return Some(common);
                    }
                    return Some(canon_gitdir);
                }
            }
            cursor = dir.parent();
        }
    }
    None
}

fn build_readonly_kernel_request(
    command: &str,
    cwd: &Path,
    workspace: &Path,
    home: &Path,
    timeout: Duration,
    read_roots: &[PathBuf],
) -> peer_sandbox::sandbox::readonly_kernel::ReadOnlyExecRequest {
    let mut authorized_read_roots = vec![workspace.to_path_buf()];
    if cwd != workspace {
        authorized_read_roots.push(cwd.to_path_buf());
    }
    for root in read_roots {
        if !authorized_read_roots
            .iter()
            .any(|existing| existing == root)
        {
            authorized_read_roots.push(root.clone());
        }
    }
    let git_common_dir = resolve_git_common_dir(cwd, workspace);
    peer_sandbox::sandbox::readonly_kernel::ReadOnlyExecRequest {
        command: command.to_owned(),
        cwd: cwd.to_path_buf(),
        authorized_read_roots,
        user_home: std::env::home_dir(),
        data_home: Some(home.to_path_buf()),
        git_common_dir,
        extra_denied_paths: Vec::new(),
        timeout: timeout.min(Duration::from_secs(15)),
    }
}

async fn run_readonly_kernel(
    req: peer_sandbox::sandbox::readonly_kernel::ReadOnlyExecRequest,
    port: EffectAdmission,
    cancel: CancellationToken,
) -> EffectOutcome {
    use peer_sandbox::sandbox::{RunExit, readonly_kernel::ReadOnlyExecOutcome};
    if cancel.is_cancelled() || port.check().await.is_err() {
        return EffectOutcome::not_dispatched("diagnostic_interrupted");
    }
    let outcome =
        peer_sandbox::sandbox::readonly_kernel::ReadOnlyExecKernel::execute(&req, &cancel).await;
    if cancel.is_cancelled() || port.check().await.is_err() {
        return EffectOutcome::failed("diagnostic_interrupted");
    }
    match outcome {
        ReadOnlyExecOutcome::Executed(receipt) => {
            let stdout = peer_store::memory_markdown::redact_credential_text(
                &String::from_utf8_lossy(&receipt.stdout),
            );
            let stderr = peer_store::memory_markdown::redact_credential_text(
                &String::from_utf8_lossy(&receipt.stderr),
            );
            let (success, exit_code, timed_out, cancelled) = match receipt.exit {
                RunExit::Exited { success, code } => (success, code, false, false),
                RunExit::TimedOut => (false, None, true, false),
                RunExit::Cancelled => (false, None, false, true),
            };
            let kernel_eperm = !success && peer_policy::is_kernel_eperm_stderr(&stderr);
            let mut output = json!({
                "stdout": stdout,
                "stderr": stderr,
                "exitCode": exit_code,
                "timedOut": timed_out,
                "cancelled": cancelled,
                "truncated": receipt.output_truncated,
                "readonlyKernel": true,
                "sandbox": "macos_seatbelt_readonly",
                "kernelEperm": kernel_eperm,
            });
            if kernel_eperm {
                output["message"] = json!(
                    "只读沙箱已阻止越权操作（系统内核返回 EPERM），请改用只读命令或调整权限。"
                );
            }
            EffectOutcome {
                status: if success { "success" } else { "failed" },
                output,
                error: if success {
                    None
                } else if kernel_eperm {
                    Some("read_only_sandbox_eperm")
                } else if timed_out {
                    Some("diagnostic_interrupted")
                } else {
                    Some("diagnostic_failed")
                },
                artifacts: vec![],
                ended: receipt.stopped_confirmed,
                materialization: None,
                input_diagnostic: None,
                not_dispatched: false,
            }
        }
        ReadOnlyExecOutcome::PolicyDenied(code) => {
            let mut out = EffectOutcome::not_dispatched("read_only_shell_denied");
            out.output = json!({
                "code": "read_only_shell_denied",
                "denialCode": format!("{code:?}"),
                "message": peer_policy::readonly_denial_message_zh(code),
                "suggestedTools": peer_policy::UNIFIED_READONLY_TOOLS,
                "readonlyKernel": true,
                "dispatched": false,
            });
            out
        }
        ReadOnlyExecOutcome::FallbackTypedTools {
            reason,
            suggested_tools,
        } => {
            let mut out = EffectOutcome::not_dispatched("read_only_sandbox_unavailable");
            out.output = json!({
                "code": "read_only_sandbox_unavailable",
                "sandboxLimitation": format!("{reason:?}"),
                "message": "当前环境未启用内核级只读沙箱，请改用类型化只读工具（读取文件、列出目录、搜索或 Git 查询）。",
                "suggestedTools": suggested_tools,
                "dispatched": false,
            });
            out
        }
        ReadOnlyExecOutcome::IoError(detail) => {
            let mut out = EffectOutcome::failed("sandbox_unavailable");
            out.output = json!({
                "code": "sandbox_unavailable",
                "readonlyKernel": true,
                "detail": detail,
                "message": "只读沙箱启动失败，已阻止无沙箱执行。",
            });
            out
        }
    }
}
impl CapabilityProvider for ShellProvider {
    fn manifests(&self) -> Vec<(String, Value)> {
        let description = if self.diagnostics_only {
            "Read files, inspect disk use and list open files using literal paths and read-only pipelines (including sed -n, nl, cut, uniq, cat -n, extended grep/rg). For Git, git_query supports snapshot/status/log/rev_parse/cat_file/ls_tree/show/diff/grep/worktree_list; read-only bash git supports status, log, diff, show, rev-parse, ls-files, worktree list, cat-file, branch, grep, ls-tree, rev-list, blame, tag, describe. File writes, scripts, raw .git/{config,hooks,credentials} access, and networking are denied."
        } else if self.background {
            "Run a bounded foreground or background shell command with governed approval. Use shell_stop with the returned task ID to stop a background command."
        } else {
            "Run a bounded foreground shell command in the active workspace with governed approval."
        };
        let mut manifests = vec![(
            "bash".into(),
            json!({"capabilityId":"local.shell.exec","displayName":"Run shell command","description":description,"riskLevel":"L3_sensitive","modeScopes":["chat","goal"],"inputSchema":{"type":"object","properties":{"command":{"type":"string"},"cwd":{"type":["string","null"],"description":"Omit or use null for the current session directory, or the workspace root if unset."},"timeoutMs":{"type":["integer","null"],"minimum":1,"maximum":MAX_TIMEOUT_MS,"default":DEFAULT_TIMEOUT_MS,"description":TIMEOUT_DETAIL},"background":{"type":"boolean"}},"required":["command"],"additionalProperties":false}}),
        )];
        if self.background {
            manifests.push((
                "shell_stop".into(),
                json!({"capabilityId":"local.shell.stop","displayName":"Stop shell task","description":"Stop a background shell task owned by this execution using its opaque task ID.","riskLevel":"L2_low_write","modeScopes":["chat","goal"],"inputSchema":{"type":"object","properties":{"taskId":{"type":"string","minLength":43,"maxLength":43},"reason":{"type":"string"}},"required":["taskId"],"additionalProperties":false}}),
            ));
        }
        manifests
    }
    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        self.prepare_with_diagnostic(capability, args, workspace, home)
            .map_err(|err| err.error)
    }

    fn prepare_with_diagnostic(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, PrepareError> {
        self.prepare_in_scope(capability, args, workspace, home, None)
    }

    fn prepare_in_scope(
        &mut self,
        capability: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
        scope: Option<&write_scope::WriteScope>,
    ) -> Result<Box<dyn PreparedEffect>, PrepareError> {
        if self.background && capability == "local.shell.stop" {
            return ShellStop::prepare(args, workspace).map_err(Into::into);
        }
        if capability != "local.shell.exec" {
            return Err(HostError("tool_not_projected").into());
        }
        validate_shape(&args, &["command", "cwd", "timeoutMs", "background"])?;
        let timeout = shell_timeout(&args)?;
        let background = args
            .get("background")
            .map(|value| value.as_bool().ok_or(INVALID_BACKGROUND))
            .transpose()?
            .unwrap_or(false);
        if background && !self.background {
            return Err(HostError("native_background_shell_unsupported").into());
        }
        let command = validate_command(
            args.get("command")
                .ok_or(COMMAND_MISSING)?
                .as_str()
                .ok_or(COMMAND_NOT_STRING)?,
        )?
        .to_owned();
        let explicit_cwd = args.get("cwd").filter(|value| !value.is_null());
        let cwd_input = explicit_cwd
            .map(|value| value.as_str().ok_or(CWD_NOT_STRING))
            .transpose()?;
        let builtin = diagnostic::needs_projection(&command);
        let diagnostics_only = self.diagnostics_only || builtin;
        let read_roots = scope
            .map(write_scope::WriteScope::read_roots)
            .unwrap_or(&[]);
        let scoped = scope
            .filter(|_| !diagnostics_only)
            .map(|scope| scoped::ScopedCommand::prepare(scope, &command, cwd_input, background))
            .transpose()?;
        let risk = if diagnostics_only {
            HostShellRisk::LocalRead
        } else {
            shell_risk::classify(&command).map_err(HostError)?
        };
        if scoped
            .as_ref()
            .is_some_and(|spec| spec.echo().is_none() && !spec.governed())
        {
            return Err(crate::sandbox_runtime::SHELL_UNAVAILABLE.into());
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let foreground = if background || scoped.is_some() || diagnostics_only {
            None
        } else {
            self.foreground
                .as_ref()
                .filter(|shell| !shell.is_retired())
                .cloned()
        };
        let cwd = if let Some(command) = &scoped {
            command.cwd().to_owned()
        } else if let Some(c) = cwd_input {
            if diagnostics_only {
                super::local_access::literal_in_roots(workspace, c, read_roots)?
            } else {
                resolve(workspace, c)?
            }
        } else {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let remembered = self
                .foreground
                .as_ref()
                .and_then(foreground::ForegroundShell::cwd);
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let remembered: Option<PathBuf> = None;
            remembered.unwrap_or_else(|| workspace.to_owned())
        };
        let invalid_cwd = || -> PrepareError {
            if explicit_cwd.is_some() {
                CWD_UNAVAILABLE.into()
            } else {
                HostError("invalid_cwd").into()
            }
        };
        let cwd_in_verified_read_root = diagnostics_only
            && read_roots.iter().any(|root| {
                let Ok(rel) = cwd.strip_prefix(root) else {
                    return false;
                };
                rel.as_os_str().is_empty() || peer_policy::classify_path(rel).is_allowed()
            });
        if !cwd_in_verified_read_root
            && crate::harness::permissions::protected_runtime_path(
                cwd.strip_prefix(workspace).unwrap_or(&cwd),
            )
        {
            return Err(HostError("protected_tool_target_denied").into());
        }
        if !cwd.is_dir() {
            return Err(invalid_cwd());
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let cwd = if foreground.is_some() {
            std::fs::canonicalize(cwd).map_err(|_| invalid_cwd())?
        } else {
            cwd
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let foreground = foreground
            .map(|actor| foreground::ShellScope::observe(&cwd).map(|scope| (actor, scope)))
            .transpose()?;
        let (diagnostic, readonly_kernel, readonly_kernel_fallback, diagnostic_facts) =
            if !diagnostics_only {
                (None, None, None, None)
            } else if background || scoped.is_some() {
                (
                    None,
                    None,
                    None,
                    Some(
                        json!({"kind":"denied","stage":1,"reason":"unsupported_scope","dispatched":false}),
                    ),
                )
            } else {
                use peer_sandbox::sandbox::readonly_kernel::{
                    ReadOnlyExecKernel, ReadOnlyKernelStatus,
                };
                let status = ReadOnlyExecKernel::platform_status();
                let wants_inventory = diagnostic::uses_host_inventory_projection(&command);
                if self.diagnostics_only
                    && matches!(status, ReadOnlyKernelStatus::KernelEnforced)
                    && !wants_inventory
                {
                    let mut policy_roots = read_roots.to_vec();
                    if !policy_roots.iter().any(|r| r == workspace) {
                        policy_roots.push(workspace.to_path_buf());
                    }
                    if cwd != workspace && !policy_roots.iter().any(|r| r == &cwd) {
                        policy_roots.push(cwd.clone());
                    }
                    match peer_policy::classify_readonly_command_with_roots(&command, &policy_roots)
                    {
                        peer_policy::CommandVerdict::AllowedReadOnly => {
                            let req = build_readonly_kernel_request(
                                &command, &cwd, workspace, home, timeout, read_roots,
                            );
                            let facts = json!({
                                "kind": "seatbelt_readonly",
                                "readonlyKernel": true,
                                "cwd": cwd,
                                "workspace": workspace,
                            });
                            (None, Some(req), None, Some(facts))
                        }
                        peer_policy::CommandVerdict::Denied(code) => (
                            None,
                            None,
                            None,
                            Some(json!({
                                "kind": "denied",
                                "code": "read_only_shell_denied",
                                "stage": 1,
                                "reason": format!("{code:?}"),
                                "denialCode": format!("{code:?}"),
                                "message": peer_policy::readonly_denial_message_zh(code),
                                "suggestedTools": peer_policy::UNIFIED_READONLY_TOOLS,
                                "readonlyKernel": true,
                                "dispatched": false,
                            })),
                        ),
                    }
                } else {
                    match diagnostic::PreparedRead::parse(&command, &cwd, workspace, home) {
                        Ok(plan) => {
                            let facts = plan.facts();
                            (Some(plan), None, None, Some(facts))
                        }
                        Err((stage, reason)) => match status {
                            ReadOnlyKernelStatus::KernelEnforced
                                if self.diagnostics_only
                                    && diagnostic::can_route_du_or_stat_to_kernel(&command) =>
                            {
                                let req = build_readonly_kernel_request(
                                    &command, &cwd, workspace, home, timeout, read_roots,
                                );
                                let facts = json!({
                                    "kind": "seatbelt_readonly",
                                    "readonlyKernel": true,
                                    "cwd": cwd,
                                    "workspace": workspace,
                                });
                                (None, Some(req), None, Some(facts))
                            }
                            ReadOnlyKernelStatus::FallbackTypedTools { reason: limit }
                                if self.diagnostics_only =>
                            {
                                let facts = json!({
                                    "kind": "fallback_typed_tools",
                                    "reason": reason,
                                    "stage": stage,
                                    "sandboxLimitation": format!("{limit:?}"),
                                    "suggestedTools": peer_policy::UNIFIED_READONLY_TOOLS,
                                    "dispatched": false,
                                });
                                (None, None, Some(limit), Some(facts))
                            }
                            _ => (
                                None,
                                None,
                                None,
                                Some(
                                    json!({"kind":"denied","stage":stage,"reason":reason,"dispatched":false}),
                                ),
                            ),
                        },
                    }
                }
            };
        Ok(Box::new(ShellEffect {
            diagnostic,
            readonly_kernel,
            readonly_kernel_fallback,
            diagnostic_facts,
            args,
            cwd,
            command,
            background,
            timeout,
            handle: format!("shell_{}", uuid::Uuid::new_v4()),
            home: home.into(),
            risk,
            scoped,
            port: None,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            foreground,
        }))
    }
}
impl PreparedEffect for ShellEffect {
    fn prepared_read(&self) -> Option<PreparedReadProof> {
        (self.diagnostic.is_some() || self.readonly_kernel.is_some()).then(|| {
            PreparedReadProof(crate::sandbox_runtime::digest(
                self.args.to_string().as_bytes(),
            ))
        })
    }
    fn discovers_read_scopes(&self) -> bool {
        self.diagnostic.is_some() || self.readonly_kernel.is_some()
    }

    fn read_only_diagnostic(&self) -> Option<Value> {
        self.diagnostic_facts.clone()
    }
    fn working_directory(&self) -> Option<&Path> {
        Some(&self.cwd)
    }
    fn write_scope_facts(&self) -> Option<Value> {
        self.scoped.as_ref().map(scoped::ScopedCommand::facts)
    }
    fn admission(&mut self, port: EffectAdmission) {
        self.port = Some(port);
    }
    fn args(&self) -> &Value {
        &self.args
    }
    fn permission(&self) -> ProviderPermission {
        ProviderPermission::Shell
    }
    fn risk(&self) -> Option<HostShellRisk> {
        Some(self.risk)
    }
    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some((_, scope)) = &self.foreground {
            return Ok(scope.declared().to_vec());
        }
        peer_store::provider_execution_scopes(&self.cwd).map_err(Into::into)
    }
    fn handle(&self) -> Option<&str> {
        self.owned_command().then_some(&self.handle)
    }
    fn owned_command(&self) -> bool {
        self.diagnostic
            .as_ref()
            .is_some_and(diagnostic::PreparedRead::owned)
            || (self.diagnostic_facts.is_none()
                && self.scoped.is_none()
                && !self.foreground_shell())
    }
    fn background_shell(&self) -> bool {
        self.background
    }
    fn foreground_shell(&self) -> bool {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        return self.foreground.is_some();
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        return false;
    }
    fn start(
        mut self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        let port = self
            .port
            .take()
            .ok_or(HostError("execution_admission_closed"))?;
        let timeout = self.timeout;
        if let Some(plan) = self.diagnostic.take() {
            return Ok(Box::pin(plan.run(port, cancel, timeout)));
        }
        if let Some(req) = self.readonly_kernel.take() {
            return Ok(Box::pin(run_readonly_kernel(req, port, cancel)));
        }
        if let Some(reason) = self.readonly_kernel_fallback.take() {
            let mut out = EffectOutcome::not_dispatched("read_only_sandbox_unavailable");
            out.output = json!({
                "code": "read_only_sandbox_unavailable",
                "sandboxLimitation": format!("{reason:?}"),
                "message": "当前环境未启用内核级只读沙箱，请改用类型化只读工具（读取文件、列出目录、搜索或 Git 查询）。",
                "suggestedTools": peer_policy::UNIFIED_READONLY_TOOLS,
                "dispatched": false,
            });
            return Ok(Box::pin(async move { out }));
        }
        if let Some(facts) = self
            .diagnostic_facts
            .take()
            .filter(|f| f["kind"] == "denied" && f["readonlyKernel"] == true)
        {
            let mut out = EffectOutcome::not_dispatched("read_only_shell_denied");
            out.output = facts;
            return Ok(Box::pin(async move { out }));
        }
        if self.diagnostic_facts.is_some() {
            return Err(HostError("read_only_shell_denied"));
        }
        if let Some(scoped) = self.scoped.take() {
            return Ok(Box::pin(async move {
                if let Err(error) = port.check().await.and_then(|()| scoped.check_current()) {
                    return EffectOutcome::not_dispatched(error.0);
                }
                if cancel.is_cancelled() {
                    return EffectOutcome::not_dispatched("CANCELLED");
                }
                if let Some(stdout) = scoped.echo() {
                    return EffectOutcome {
                        status: "success",
                        output: json!({"stdout":stdout,"stderr":"","exitCode":0,"timedOut":false,"cancelled":false}),
                        error: None,
                        artifacts: vec![],
                        ended: true,
                        materialization: None,
                        input_diagnostic: None,
                        not_dispatched: false,
                    };
                }
                if !scoped.governed() {
                    return EffectOutcome::not_dispatched(
                        crate::sandbox_runtime::SANDBOX_UNAVAILABLE,
                    );
                }
                let path = resolve_toolchain_path(&scoped.programs()).await;
                if let Err(error) = port.check().await.and_then(|()| scoped.check_current()) {
                    return EffectOutcome::not_dispatched(error.0);
                }
                if cancel.is_cancelled() {
                    return EffectOutcome::not_dispatched("CANCELLED");
                }
                let ran = tokio::time::timeout(
                    timeout,
                    tokio::task::spawn_blocking(move || scoped.run_with_path(&path)),
                )
                .await;
                match ran {
                    Ok(Ok(result)) => scoped::outcome(result),
                    Ok(Err(_)) => EffectOutcome::failed("execution_outcome_unknown"),
                    Err(_) => EffectOutcome::failed("shell_timeout"),
                }
            }));
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some((foreground, scope)) = self.foreground.take() {
            return Ok(Box::pin(foreground.run(*self, scope, call, cancel, port)));
        }
        Ok(Box::pin(async move {
            match self.run(call, cancel, port).await {
                Ok(outcome) => outcome,
                Err(error) if error.0 == "CANCELLED" => EffectOutcome::not_dispatched(error.0),
                Err(error) => EffectOutcome::failed(error.0),
            }
        }))
    }
}
#[cfg(windows)]
pub(crate) fn windows_shell_command(script: &str) -> tokio::process::Command {
    static SHELL: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let binary = SHELL.get_or_init(|| {
        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                let candidate = dir.join("pwsh.exe");
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
        std::path::PathBuf::from("powershell.exe")
    });
    let mut command = tokio::process::Command::new(binary);
    let wrapped = format!(
        "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n{script}"
    );
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
        ])
        .arg(wrapped)
        .creation_flags(crate::recorder::CREATE_NO_WINDOW);
    command
}

fn platform_shell(script: &str) -> tokio::process::Command {
    #[cfg(unix)]
    {
        let mut command = tokio::process::Command::new("/bin/sh");
        command.arg("-c").arg(script);
        command
    }
    #[cfg(windows)]
    {
        windows_shell_command(script)
    }
}

impl ShellEffect {
    async fn spawn(
        &self,
        port: &EffectAdmission,
        artifacts: &ShellArtifacts,
    ) -> Result<tokio::process::Child, HostError> {
        port.check().await?;
        let mut command = platform_shell(&self.command);
        command.env(
            "PATH",
            resolve_toolchain_path(&["pnpm", "rg", "cargo"]).await,
        );
        #[cfg(unix)]
        command.process_group(0);
        command
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        port.command_starting().await?;
        artifacts
            .check_current()
            .map_err(|_| HostError("shell_artifact_unavailable"))?;
        command.spawn().map_err(|_| HostError("shell_spawn_failed"))
    }
    async fn run(
        self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
        port: EffectAdmission,
    ) -> Result<EffectOutcome, HostError> {
        let now = call.started_at();
        port.check().await?;
        if cancel.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        let mut metadata = json!({
            "taskId": self.handle, "toolCallId": call.tool_call_id(),
            "command": self.command, "cwd": self.cwd, "startedAt": now, "status": "running"
        });
        let (mut artifacts, out, err) =
            match ShellArtifacts::begin(&self.home, now, &self.handle, &metadata) {
                Ok(artifacts) => artifacts,
                Err(_) => return Ok(EffectOutcome::not_dispatched("shell_artifact_unavailable")),
            };
        let mut child = match self.spawn(&port, &artifacts).await {
            Ok(child) => child,
            Err(error) => {
                // The spawn seam returned before creating a child.
                let mut outcome = EffectOutcome::not_dispatched(error.0);
                outcome.output =
                    json!({"taskId":self.handle,"interrupted":true,"stopReason":error.0});
                metadata["status"] = json!(outcome.status);
                metadata["managedProcessEnded"] = json!(true);
                metadata["notDispatched"] = json!(true);
                metadata["error"] = json!(error.0);
                if artifacts.finish(&metadata).is_err() {
                    artifact_failed(&mut outcome);
                }
                return Ok(outcome);
            }
        };
        let pid = child.id().expect("newly spawned child has a PID");
        let registered = async {
            port.command_started(pid).await?;
            if !self.background {
                return Ok(());
            }
            let reference = format!("local-shell-artifact://{}", self.handle);
            let artifacts = artifact_refs(&reference);
            port.background_shell_started(EffectOutcome {
                status: "success",
                output: json!({
                    "taskId":self.handle, "backgroundTaskId":self.handle,
                    "toolCallId":call.tool_call_id(), "command":self.command, "cwd":self.cwd,
                    "status":"running", "startedAt":now, "timeoutMs":self.timeout.as_millis(),
                    "artifactRef":reference, "artifactRefs":artifacts,
                }),
                error: None,
                artifacts,
                ended: false,
                materialization: None,
                input_diagnostic: None,
                not_dispatched: false,
            })
            .await
        }
        .await;
        if let Err(error) = registered {
            let ended = terminate(&mut child, pid).await;
            let mut outcome = EffectOutcome::failed(if ended {
                error.0
            } else {
                "execution_outcome_unknown"
            });
            if ended && error.0 == "CANCELLED" {
                outcome.status = "cancelled";
            }
            outcome.ended = ended;
            outcome.output = json!({"taskId":self.handle,"interrupted":true,"stopReason":error.0});
            metadata["status"] = json!(outcome.status);
            metadata["managedProcessEnded"] = json!(ended);
            metadata["error"] = json!(error.0);
            if artifacts.finish(&metadata).is_err() {
                artifact_failed(&mut outcome);
            }
            return Ok(outcome);
        }
        let mut stdout = child.stdout.take().expect("configured piped stdout");
        let mut stderr = child.stderr.take().expect("configured piped stderr");
        let mut out = CapturedStream::new(out);
        let mut err = CapturedStream::new(err);
        let result = {
            let completion = async {
                let (_, _, exit) =
                    tokio::try_join!(out.drain(&mut stdout), err.drain(&mut stderr), async {
                        child.wait().await.map_err(|_| "shell_wait_failed")
                    },)?;
                Ok::<_, &'static str>(exit)
            };
            let completion = tokio::time::timeout(self.timeout, completion);
            tokio::pin!(completion);
            let mut tick = tokio::time::interval(Duration::from_millis(100));
            tick.tick().await;
            loop {
                tokio::select! { biased;
                    _ = cancel.cancelled() => break Err("CANCELLED"),
                    _ = tick.tick(), if !self.background => if let Err(error) = port.check().await { break Err(error.0) },
                    result = &mut completion => break result.unwrap_or(Err("shell_timeout")),
                }
            }
        };
        let ended = if result.is_err() || !group_absent(pid) {
            terminate(&mut child, pid).await
        } else {
            true
        };
        let streams = tokio::join!(out.finish(), err.finish());
        let mut outcome = match result {
            Ok(exit) if ended => EffectOutcome {
                status: if exit.success() { "success" } else { "failed" },
                output: json!({
                    "taskId": self.handle, "stdout": out.preview(), "stderr": err.preview(),
                    "exitCode": exit.code(), "timedOut": false, "cancelled": false,
                }),
                error: None,
                artifacts: vec![],
                ended,
                materialization: None,
                input_diagnostic: None,
                not_dispatched: false,
            },
            Ok(_) => {
                let mut unknown = EffectOutcome::failed("execution_outcome_unknown");
                unknown.output = json!({"taskId":self.handle});
                unknown
            }
            Err(reason) => {
                let mut failed = EffectOutcome::failed(if ended {
                    reason
                } else {
                    "execution_outcome_unknown"
                });
                if reason == "CANCELLED" {
                    failed.status = "cancelled";
                }
                failed.output = json!({
                    "taskId": self.handle, "timedOut": reason == "shell_timeout",
                    "cancelled": reason == "CANCELLED", "interrupted": true, "stopReason": reason,
                    "stdout":out.preview(), "stderr":err.preview(), "exitCode":null,
                });
                failed
            }
        };
        outcome.ended = ended;
        if out.preview_truncated() || err.preview_truncated() {
            outcome.output["truncated"] = json!(true);
        }
        metadata["status"] = json!(outcome.status);
        metadata["output"] = outcome.output.clone();
        metadata["managedProcessEnded"] = json!(ended);
        metadata["truncated"] = json!(out.artifact_truncated || err.artifact_truncated);
        if streams.0.is_err()
            || streams.1.is_err()
            || artifacts.finish(&metadata).is_err()
            || outcome.error == Some("shell_artifact_unavailable")
        {
            artifact_failed(&mut outcome);
            return Ok(outcome);
        }
        let reference = format!("local-shell-artifact://{}", self.handle);
        outcome.artifacts = artifact_refs(&reference);
        Ok(outcome)
    }
}

fn artifact_refs(reference: &str) -> Vec<String> {
    ["stdout", "stderr", "metadata"]
        .into_iter()
        .map(|name| format!("{reference}/{name}"))
        .collect()
}

struct ShellStop {
    args: Value,
    task_id: String,
    workspace: PathBuf,
    port: Option<EffectAdmission>,
}

impl ShellStop {
    fn prepare(args: Value, workspace: &Path) -> Result<Box<dyn PreparedEffect>, HostError> {
        validate_shape(&args, &["taskId", "reason"])?;
        let task_id = string(&args, "taskId")?.trim();
        if !peer_protocol::shell_task_id_valid(task_id) {
            return Err(HostError("invalid_task_id"));
        }
        if args
            .get("reason")
            .is_some_and(|reason| reason.as_str().is_none_or(|reason| reason.len() > 512))
        {
            return Err(HostError("invalid_stop_reason"));
        }
        Ok(Box::new(Self {
            task_id: task_id.into(),
            args,
            workspace: workspace.into(),
            port: None,
        }))
    }
}

impl PreparedEffect for ShellStop {
    fn admission(&mut self, port: EffectAdmission) {
        self.port = Some(port);
    }
    fn args(&self) -> &Value {
        &self.args
    }
    fn permission(&self) -> ProviderPermission {
        ProviderPermission::ShellStop
    }
    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError> {
        peer_store::provider_execution_scopes(&self.workspace).map_err(Into::into)
    }
    fn start(
        mut self: Box<Self>,
        _: ProviderCall,
        _: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        let port = self
            .port
            .take()
            .ok_or(HostError("execution_admission_closed"))?;
        Ok(Box::pin(async move {
            port.stop_background_shell(self.task_id)
                .await
                .unwrap_or_else(|error| {
                    if error.0 == "execution_outcome_unknown" {
                        let mut outcome = EffectOutcome::failed(error.0);
                        outcome.ended = false;
                        outcome
                    } else {
                        EffectOutcome::not_dispatched(error.0)
                    }
                })
        }))
    }
}

fn artifact_failed(outcome: &mut EffectOutcome) {
    outcome.status = "failed";
    outcome.error = Some("execution_outcome_unknown");
    outcome.output["artifactError"] = json!("shell_artifact_unavailable");
}

async fn terminate(child: &mut tokio::process::Child, pid: u32) -> bool {
    stop_owned_group(child, pid, Duration::from_millis(2200)).await
}

const PREVIEW_BYTES: usize = 65_536;
const ARTIFACT_BYTES: usize = 2_000_000;

struct CapturedStream {
    file: tokio::fs::File,
    // Credentials (including multiline keys) can straddle arbitrary pipe reads.
    // Hold only the bounded artifact in memory until its writer reaches EOF.
    bytes: Vec<u8>,
    sealed: bool,
    artifact_truncated: bool,
}

impl CapturedStream {
    fn new(file: std::fs::File) -> Self {
        Self {
            file: tokio::fs::File::from_std(file),
            bytes: Vec::new(),
            sealed: false,
            artifact_truncated: false,
        }
    }

    async fn drain(&mut self, stream: &mut (impl AsyncRead + Unpin)) -> Result<(), &'static str> {
        let mut chunk = [0; 16_384];
        loop {
            let count = stream
                .read(&mut chunk)
                .await
                .map_err(|_| "shell_output_failed")?;
            if count == 0 {
                return Ok(());
            }
            self.append(&chunk[..count]);
        }
    }

    fn append(&mut self, bytes: &[u8]) {
        let stored = bytes
            .len()
            .min(ARTIFACT_BYTES.saturating_sub(self.bytes.len()));
        self.bytes.extend_from_slice(&bytes[..stored]);
        self.artifact_truncated |= stored < bytes.len();
    }

    fn redacted(&self) -> std::borrow::Cow<'_, [u8]> {
        if self.sealed {
            return std::borrow::Cow::Borrowed(&self.bytes);
        }
        let raw = String::from_utf8_lossy(&self.bytes);
        let safe = peer_store::memory_markdown::redact_credential_text(&raw);
        if safe == raw {
            std::borrow::Cow::Borrowed(&self.bytes)
        } else {
            std::borrow::Cow::Owned(safe.into_bytes())
        }
    }

    fn preview(&self) -> String {
        let safe = self.redacted();
        String::from_utf8_lossy(&safe[..safe.len().min(PREVIEW_BYTES)]).into_owned()
    }

    fn preview_truncated(&self) -> bool {
        self.bytes.len() > PREVIEW_BYTES || self.artifact_truncated
    }

    async fn finish(&mut self) -> std::io::Result<()> {
        if let std::borrow::Cow::Owned(safe) = self.redacted() {
            self.bytes = safe;
        }
        self.artifact_truncated |= self.bytes.len() > ARTIFACT_BYTES;
        self.bytes.truncate(ARTIFACT_BYTES);
        self.sealed = true;
        self.file.write_all(&self.bytes).await?;
        if self.artifact_truncated {
            self.file.write_all(b"\n...[artifact truncated]\n").await?;
        }
        self.file.flush().await?;
        self.file.sync_all().await
    }
}

pub(crate) fn shell_stop_outcome(
    handle: &str,
    args: &Value,
    stopped: bool,
    outcome: &EffectOutcome,
) -> Result<EffectOutcome, HostError> {
    if outcome.error == Some("execution_outcome_unknown") {
        return Err(HostError("execution_outcome_unknown"));
    }
    let reason = if stopped {
        args["reason"]
            .as_str()
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .unwrap_or("cancelled")
    } else {
        "already_ended"
    };
    let status = match (outcome.status, outcome.output["timedOut"].as_bool()) {
        ("success", _) => "completed",
        (_, Some(true)) => "timeout",
        (status, _) => status,
    };
    Ok(EffectOutcome {
        status: "success",
        output: json!({
            "taskId":handle, "stopped":stopped, "status":status, "reason":reason,
            "originalToolCallId":outcome.output["toolCallId"],
            "artifactRef":format!("local-shell-artifact://{handle}"), "artifactRefs":outcome.artifacts,
            "task":outcome.output,
        }),
        error: None,
        artifacts: outcome.artifacts.clone(),
        ended: true,
        materialization: None,
        input_diagnostic: None,
        not_dispatched: false,
    })
}

pub(crate) fn background_start_fields(result: &Value) -> serde_json::Map<String, Value> {
    [
        "taskId",
        "backgroundTaskId",
        "toolCallId",
        "status",
        "startedAt",
        "timeoutMs",
        "artifactRef",
        "artifactRefs",
    ]
    .into_iter()
    .map(|key| (key.to_owned(), result["output"][key].clone()))
    .collect()
}

pub(crate) fn restore_background_start_fields(
    result: &mut Value,
    startup: Option<serde_json::Map<String, Value>>,
) -> Result<(), HostError> {
    if let Some(startup) = startup
        && result["output"]["nativeContentRef"].is_object()
    {
        result["output"]
            .as_object_mut()
            .ok_or(HostError("artifact_invalid"))?
            .extend(startup);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effect_admission::AdmissionRequest;

    #[tokio::test]
    async fn stream_redacts_across_reads_and_before_preview_clipping() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut stream = CapturedStream::new(file.reopen().unwrap());
        stream.append(&vec![b' '; PREVIEW_BYTES - 8]);
        stream.append(b"AKIA0123");
        stream.append(b"456789ABCDEF sk-test1234 Bear");
        stream.append(b"er token123 PASSWORD=pass123\nkeep");
        assert!(std::fs::read(file.path()).unwrap().is_empty());
        assert!(!stream.preview().contains("AKIA"));
        stream.finish().await.unwrap();
        let text = std::fs::read_to_string(file.path()).unwrap();
        assert_eq!(
            text.trim_start(),
            "[REDACTED_AWS_KEY] [REDACTED_API_KEY] Bearer [REDACTED_TOKEN] PASSWORD=[REDACTED]\nkeep"
        );
    }

    #[test]
    fn shell_timeout_defaults_bounds_and_invalid_values_match_schema() {
        for (args, ms) in [
            (json!({}), 120_000),
            (json!({"timeoutMs": null}), 120_000),
            (json!({"timeoutMs": 1}), 1),
            (json!({"timeoutMs": 1.0}), 1),
            (json!({"timeoutMs": 600_000}), 600_000),
        ] {
            assert_eq!(shell_timeout(&args).unwrap(), Duration::from_millis(ms));
        }
        for value in [
            json!(600_001),
            json!(u64::MAX),
            json!(0),
            json!(-1),
            json!(1.5),
            json!("500"),
            json!(false),
            json!([]),
            json!({}),
        ] {
            assert_eq!(
                shell_timeout(&json!({"timeoutMs": value})).unwrap_err(),
                INVALID_TIMEOUT
            );
        }
        for non_json in ["NaN", "Infinity", "1e999"] {
            assert!(serde_json::from_str::<Value>(non_json).is_err());
        }
        let projected = ShellProvider::new(ShellHostMode::OneShot).manifests();
        let schema = &projected[0].1["inputSchema"]["properties"]["timeoutMs"];
        let manifest: Value = serde_json::from_str(include_str!(
            "../../../../capabilities/local.shell.exec.json"
        ))
        .unwrap();
        for key in ["type", "minimum", "maximum", "default"] {
            assert_eq!(
                schema[key],
                manifest["inputSchema"]["properties"]["timeoutMs"][key]
            );
        }
    }

    #[test]
    fn prepare_preserves_validation_codes_and_supplies_fixed_field_diagnostics() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path();
        let provider = &mut ShellProvider::new(ShellHostMode::OneShot);
        for (args, code, reason, field) in [
            (
                json!({}),
                "tool_arguments_invalid",
                "command_missing",
                "command",
            ),
            (
                json!({"command":["secret"]}),
                "tool_arguments_invalid",
                "command_not_string",
                "command",
            ),
            (
                json!({"unrecognized":"secret"}),
                "tool_arguments_invalid",
                "arguments_shape_invalid",
                "arguments",
            ),
            (
                json!({"command":"echo hi", "cwd": 7}),
                "invalid_cwd",
                "cwd_not_string",
                "cwd",
            ),
            (
                json!({"command":"echo hi", "cwd": "nonexistent-private-directory"}),
                "invalid_cwd",
                "cwd_unavailable",
                "cwd",
            ),
            (
                json!({"command":"echo hi", "background": "yes"}),
                "invalid_background",
                "background_not_boolean",
                "background",
            ),
            (
                json!({"command":"echo hi", "timeoutMs": 0}),
                "invalid_timeout",
                "timeout_out_of_range",
                "timeoutMs",
            ),
        ] {
            let error = provider
                .prepare_with_diagnostic("local.shell.exec", args.clone(), workspace, workspace)
                .err()
                .expect("invalid arguments");
            assert_eq!(error.error.to_string(), code);
            assert_eq!(
                provider
                    .prepare("local.shell.exec", args, workspace, workspace)
                    .err(),
                Some(error.error)
            );
            let diagnostic = error.input.unwrap().tool_error();
            assert_eq!(diagnostic["code"], code);
            assert_eq!(diagnostic["reasonCode"], reason);
            assert_eq!(diagnostic["field"], field);
            assert!(!diagnostic.to_string().contains("secret"));
            assert!(
                !diagnostic
                    .to_string()
                    .contains("nonexistent-private-directory")
            );
        }
        let destructive = provider
            .prepare_with_diagnostic(
                "local.shell.exec",
                json!({"command":"rm -rf safe-test-nonexistent"}),
                workspace,
                workspace,
            )
            .err()
            .expect("destructive command blocked");
        assert_eq!(destructive.error.0, "destructive_command");
        assert!(destructive.input.is_none());
    }

    #[test]
    fn null_cwd_uses_the_same_scope_as_an_omitted_cwd() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = ShellProvider::new(ShellHostMode::OneShot);
        let prepare = |provider: &mut ShellProvider, args| {
            provider
                .prepare("local.shell.exec", args, root.path(), root.path())
                .unwrap()
        };
        let omitted = prepare(&mut provider, json!({"command":"pwd"}));
        let null = prepare(&mut provider, json!({"command":"pwd","cwd":null}));
        assert_eq!(null.scopes().unwrap(), omitted.scopes().unwrap());
    }

    #[tokio::test]
    async fn cancellation_at_durable_starting_is_cancelled_without_spawn_and_seals_its_artifact() {
        let root = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let mut effect = ShellProvider::new(ShellHostMode::OneShot)
            .prepare(
                "local.shell.exec",
                json!({"command":"printf forbidden > should-not-exist"}),
                workspace.path(),
                root.path(),
            )
            .unwrap();
        let handle = effect.handle().unwrap().to_owned();
        let cancel = CancellationToken::new();
        let (port, mut requests) = EffectAdmission::channel(&cancel);
        effect.admission(port);
        let at = "2026-11-18T00:00:00.000Z";
        let outcome = effect
            .start(ProviderCall::new("ordinary", "call", at), cancel)
            .unwrap();
        let host = async {
            let mut starting = 0;
            while let Some(request) = requests.recv().await {
                match request {
                    AdmissionRequest::Check(reply) => {
                        reply.send(Ok(())).unwrap();
                    }
                    AdmissionRequest::CommandStarting(reply) => {
                        starting += 1;
                        reply.send(Err(HostError("CANCELLED"))).unwrap();
                    }
                    _ => panic!("no child or connection may be started after denied starting"),
                }
            }
            starting
        };
        let (outcome, starting) = tokio::join!(outcome, host);
        assert_eq!(starting, 1);
        assert_eq!(outcome.status, "cancelled");
        assert_eq!(outcome.error, Some("CANCELLED"));
        assert!(outcome.ended && outcome.not_dispatched);
        assert!(!workspace.path().join("should-not-exist").exists());
        let metadata: Value = serde_json::from_slice(
            &std::fs::read(
                root.path()
                    .join("shell-artifacts/2026-11-18")
                    .join(handle)
                    .join("metadata.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(metadata["status"], "cancelled");
        assert_eq!(metadata["notDispatched"], true);
        assert_eq!(metadata["managedProcessEnded"], true);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn r43_shell_provider_readonly_uses_seatbelt_kernel_and_blocks_escapes() {
        let dir = tempfile::tempdir_in("/private/tmp").unwrap();
        let root = dir.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let home = root.join("data_home");
        std::fs::create_dir_all(repo.join("src/credentials")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(repo.join("README.md"), "alpha\nneedle hit\ngamma\n").unwrap();
        std::fs::write(
            repo.join("src/credentials/helper.rs"),
            "pub fn helper() {}\n",
        )
        .unwrap();
        std::fs::write(repo.join(".env"), "FAKE_ENV_SECRET=do_not_leak\n").unwrap();
        std::fs::write(repo.join(".env.example"), "FAKE_ENV_EXAMPLE=safe\n").unwrap();
        std::os::unix::fs::symlink(repo.join(".env"), repo.join("alias_env")).unwrap();

        let git = |args: &[&str]| {
            let st = std::process::Command::new("/usr/bin/git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_AUTHOR_NAME", "T")
                .env("GIT_AUTHOR_EMAIL", "t@local")
                .env("GIT_COMMITTER_NAME", "T")
                .env("GIT_COMMITTER_EMAIL", "t@local")
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        git(&["init", "-b", "main"]);
        git(&[
            "add",
            "README.md",
            "src/credentials/helper.rs",
            ".env.example",
        ]);
        git(&["commit", "-m", "init"]);
        std::os::unix::fs::symlink(repo.join(".git/config"), repo.join("alias_git_cfg")).unwrap();

        let run_ro = |cmd: &str, expect_prepared: bool| {
            let repo = repo.clone();
            let home = home.clone();
            let cmd = cmd.to_owned();
            async move {
                let mut effect = ShellProvider::new(ShellHostMode::ReadOnlyConversation)
                    .prepare("local.shell.exec", json!({"command": cmd}), &repo, &home)
                    .unwrap();
                assert_eq!(
                    effect.prepared_read().is_some(),
                    expect_prepared,
                    "cmd={cmd}"
                );
                let cancel = CancellationToken::new();
                let (port, _host) = EffectAdmission::spawn_read_only_host(cancel.clone(), || true);
                effect.admission(port);
                effect
                    .start(
                        ProviderCall::new("ro", "call", "2026-12-24T00:00:00Z"),
                        cancel,
                    )
                    .unwrap()
                    .await
            }
        };

        // 1. Complex read-only Git/pipelines execute through real macOS Seatbelt ReadOnlyExecKernel.
        let mut allowed = vec![
            "git show HEAD:README.md | sed -n '1,2p'",
            "git cat-file -p HEAD",
            "git ls-files | head -n 5",
            "git diff HEAD -- README.md | nl",
            "cat -n src/credentials/helper.rs",
            "cat .env.example",
            "stat README.md",
            "du -sh src | head -n 1",
        ];
        if Path::new("/opt/homebrew/bin/rg").is_file() || Path::new("/usr/local/bin/rg").is_file() {
            allowed.push("git ls-files | rg -C 1 helper");
        }
        for cmd in allowed {
            let out = run_ro(cmd, true).await;
            assert_eq!(out.status, "success", "cmd={cmd} output={}", out.output);
            assert_eq!(out.output["exitCode"], 0, "cmd={cmd} output={}", out.output);
        }
        let proof = run_ro("git cat-file -p HEAD", true).await;
        assert_eq!(proof.output["readonlyKernel"], true);
        assert_eq!(proof.output["sandbox"], "macos_seatbelt_readonly");

        // 2. Write, .git/config, and fake .env denied pre-dispatch (no PreparedReadProof) with gentle Chinese explanation and zero leak.
        for cmd in ["echo nope > pwn.txt", "cat .git/config", "cat .env"] {
            let out = run_ro(cmd, false).await;
            assert!(out.not_dispatched, "cmd={cmd} output={}", out.output);
            assert_eq!(out.error, Some("read_only_shell_denied"));
            assert_eq!(out.output["readonlyKernel"], true);
            let msg = out.output["message"].as_str().unwrap_or("");
            assert!(
                msg.contains("只读") || msg.contains("已阻止"),
                "missing gentle Chinese denial for {cmd}: {msg}"
            );
            assert!(!out.output.to_string().contains("do_not_leak"));
        }
        assert!(!repo.join("pwn.txt").exists());

        // 3. Symlink aliases bypassing lexical path check MUST hit real macOS Seatbelt kernel EPERM!
        for cmd in ["cat alias_env", "cat alias_git_cfg"] {
            let out = run_ro(cmd, true).await;
            assert_eq!(out.status, "failed", "cmd={cmd} output={}", out.output);
            assert_eq!(out.error, Some("read_only_sandbox_eperm"));
            assert_eq!(out.output["kernelEperm"], true);
            assert!(
                out.output["message"]
                    .as_str()
                    .unwrap_or("")
                    .contains("EPERM")
            );
            assert!(!out.output.to_string().contains("do_not_leak"));
        }
    }
}
