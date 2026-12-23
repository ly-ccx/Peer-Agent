//! Host-side projection and enforcement of ADR 156. Kernel probes describe
//! their own test scope. They cannot issue a launch permit or an effect grant.
use crate::{CancellationToken, harness::RuntimePermissionTranslator};
pub use peer_sandbox::hooks::{Action, HookDecision, HookPhase, ScanInput};
use peer_sandbox::{
    claude_shell_gate::{
        ClaudeShellAdmission, ClaudeShellAdmissionInput, CredentialIsolation, DenialReason,
        PermissionTier, evaluate_claude_shell_admission,
    },
    hooks::{HookAuditEvent, HookSnapshot, PeerLifecycleHooks},
    sandbox::{OsExecutionSandbox, SandboxAvailability},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path, time::Duration};

pub struct RuntimeSandboxFacade;

pub const SANDBOX_UNAVAILABLE: &str = "runtime_sandbox_unavailable";
pub(crate) const SHELL_UNAVAILABLE: crate::input_diagnostic::InputDiagnostic =
    crate::input_diagnostic::InputDiagnostic::new(
        SANDBOX_UNAVAILABLE,
        SANDBOX_UNAVAILABLE,
        "command",
        "Use a structured file or Git tool. Managed shell execution requires verified kernel containment.",
    );
pub const POST_HOOK_BLOCKED: &str = "post_hook_blocked";
const POLICY_REVISION: u64 = 1;

#[derive(Clone, Copy)]
pub struct LifecycleIdentity<'a> {
    pub run: &'a str,
    pub attempt: &'a str,
    pub lease: &'a str,
    pub effect: &'a str,
}

impl RuntimeSandboxFacade {
    pub async fn status(permission: RuntimePermissionTranslator) -> Value {
        let probe = OsExecutionSandbox::probe().await;
        let input = Self::claude_shell_facts(permission, &probe.availability, false);
        let denied = match evaluate_claude_shell_admission(&input) {
            ClaudeShellAdmission::Denied(reason) => Some(reason),
            ClaudeShellAdmission::Allowed => None,
        };
        let condition = |reason: DenialReason, verified: bool| json!({"verified":verified, "denialReason":(!verified).then(|| reason.code())});
        let checks = input.checks();
        json!({
            "platform":std::env::consts::OS,
            "scope":"platform_probe",
            "probe":probe,
            "managedShell":{"available":false,"denialReason":SANDBOX_UNAVAILABLE},
            "claudeShell":{
                "enabled":false,
                "denialReason":denied.map(DenialReason::code),
                "checks":{
                    "permissionTier":condition(checks[0].0, checks[0].1),
                    "kernelSandbox":condition(checks[1].0, checks[1].1),
                    "worktree":condition(checks[2].0, checks[2].1),
                    "privatePreToolUse":condition(checks[3].0, checks[3].1),
                    "egress":condition(checks[4].0, checks[4].1),
                    "gatewayAndLaunchTicket":{
                        "verified":checks[5].1 && checks[6].1,
                        "credentialIsolation":condition(checks[5].0, checks[5].1),
                        "singleUseLaunchTicket":condition(checks[6].0, checks[6].1),
                    }
                }
            }
        })
    }

    pub(crate) fn claude_shell_facts<'a>(
        permission: RuntimePermissionTranslator,
        sandbox: &'a SandboxAvailability,
        worktree_verified: bool,
    ) -> ClaudeShellAdmissionInput<'a> {
        let permission = match permission {
            RuntimePermissionTranslator::ReadOnly => PermissionTier::ReadOnly,
            RuntimePermissionTranslator::Ask => PermissionTier::Ask,
            RuntimePermissionTranslator::AutoWorkspace => PermissionTier::AutoWorkspace,
            RuntimePermissionTranslator::FullAccess => PermissionTier::FullAccess,
        };
        ClaudeShellAdmissionInput {
            permission,
            sandbox,
            worktree_verified,
            // The file bridge has no verified native Shell launch consumer.
            private_approval_bridge_verified: false,
            egress_binding_verified: false,
            credentials: CredentialIsolation::Unverified,
            single_use_launch_ticket_verified: false,
        }
    }

    pub fn hooks() -> Value {
        json!({
            "revision": POLICY_REVISION,
            "source": "built_in_policy",
            "layers": [
                {"source":"global_read_only","rules":[
                    {"phase":"pre_dispatch","id":"dispatch_identity"},
                    {"phase":"pre_tool_use","id":"sensitive_path_protection"},
                    {"phase":"pre_tool_use","id":"destructive_command"},
                    {"phase":"post_tool_use","id":"settled_output_scan"},
                    {"phase":"pre_commit","id":"commit_gate_and_scan"},
                    {"phase":"pre_handoff","id":"handoff_scan"}
                ]},
                {"source":"workspace_reviewed","rules":[]},
                {"source":"bot_policy","rules":[]}
            ]
        })
    }

    /// The original observation is local and unprojected. A blocked scan can
    /// therefore withhold its payload without changing an actual tool outcome.
    pub(crate) fn settle_tool_output(
        home: &Path,
        ids: LifecycleIdentity<'_>,
        raw_result: &Value,
        output: &Value,
        cancel: &CancellationToken,
    ) -> Result<(), &'static str> {
        let mut original = raw_result.clone();
        original["output"] = output.clone();
        let output = serde_json::to_vec(output).map_err(|_| POST_HOOK_BLOCKED)?;
        let run = Sha256::digest(ids.run);
        let run = u128::from_be_bytes(run[..16].try_into().expect("SHA-256 prefix"));
        persist_local(
            home,
            run,
            "settled",
            &json!({
                "attempt": ids.attempt,
                "dispatch": ids.effect,
                "result": original,
            }),
        )
        .map_err(|_| POST_HOOK_BLOCKED)?;
        Self::check_hook(
            home,
            ids,
            HookPhase::PostToolUse,
            digest(&output),
            Action::ToolSettled {
                original_receipt_committed: true,
                output: &output,
            },
            cancel,
        )
    }

    pub fn check_hook(
        home: &Path,
        ids: LifecycleIdentity<'_>,
        phase: HookPhase,
        digest: [u8; 32],
        action: Action<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), &'static str> {
        use peer_sandbox::hooks::HookFacts;
        let rejection = if phase == HookPhase::PostToolUse {
            POST_HOOK_BLOCKED
        } else {
            "lifecycle_hook_denied"
        };
        if [ids.run, ids.attempt, ids.lease, ids.effect].contains(&"") {
            return Err(rejection);
        }
        let run = Sha256::digest(ids.run);
        let hash_id = |value: &str| {
            let bytes = Sha256::digest(value.as_bytes());
            u64::from_be_bytes(bytes[..8].try_into().expect("SHA-256 prefix"))
        };
        let snapshot = HookSnapshot::reviewed(POLICY_REVISION, []).map_err(|_| rejection)?;
        let verdict = PeerLifecycleHooks::evaluate(
            phase,
            &HookFacts {
                run_id: u128::from_be_bytes(run[..16].try_into().expect("SHA-256 prefix")),
                attempt_id: hash_id(ids.attempt),
                lease_epoch: hash_id(ids.lease),
                effect_id: hash_id(ids.effect),
                action_digest: digest,
                policy_revision: POLICY_REVISION,
                action,
                helper_receipts: &[],
            },
            &snapshot,
            Duration::from_secs(2),
            |event| persist_receipt(home, event),
        );
        if !cancel.is_cancelled() && verdict.decision == HookDecision::Pass {
            Ok(())
        } else {
            Err(rejection)
        }
    }
}

fn persist_receipt(home: &Path, event: &HookAuditEvent) -> io::Result<()> {
    persist_local(home, event.run_id, "hook", event)
}

fn persist_local(
    home: &Path,
    run: u128,
    category: &str,
    value: &impl serde::Serialize,
) -> io::Result<()> {
    let home = home.canonicalize()?;
    let root = home.join("runtime-sandbox-receipts");
    let run = root.join(format!("{run:032x}"));
    for directory in [&root, &run] {
        #[cfg(not(unix))]
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            builder
        };
        match builder.create(directory) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
        if directory.canonicalize()? != *directory || !directory.is_dir() {
            return Err(io::Error::other("invalid lifecycle receipt directory"));
        }
    }
    let file = tempfile::NamedTempFile::new_in(&run)?;
    serde_json::to_writer(file.as_file(), value)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(run.join(format!("{category}-{}.json", uuid::Uuid::new_v4())))?;
    Ok(())
}

pub fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub(crate) fn check_tool_inputs(
    args: &Value,
    permission: crate::capability::ProviderPermission,
    scopes: &[peer_protocol::ExecutionResourceScope],
    mut evaluate: impl FnMut([u8; 32], Action<'_>) -> Result<(), crate::capability::CapabilityError>,
) -> Result<(), crate::capability::CapabilityError> {
    use crate::capability::ProviderPermission;
    use peer_protocol::ExecutionResourceScope;
    let digest = digest(args.to_string().as_bytes());
    if permission == ProviderPermission::Shell {
        if let Some(command) = args["command"].as_str() {
            if let Some(commands) = crate::providers::shell::diagnostic::commands(command) {
                for stage in commands {
                    let argv = stage[1..].iter().map(String::as_str).collect::<Vec<_>>();
                    evaluate(
                        digest,
                        Action::Execute {
                            program: &stage[0],
                            argv: &argv,
                            destructive_grant: false,
                        },
                    )?;
                }
                return Ok(());
            }
            let mut words = command.split_ascii_whitespace();
            let program = words.next().unwrap_or_default();
            let argv: Vec<_> = words.take(257).collect();
            return evaluate(
                digest,
                Action::Execute {
                    program,
                    argv: &argv,
                    destructive_grant: false,
                },
            );
        }
        return Err(crate::capability::CapabilityError("lifecycle_hook_denied"));
    }
    if permission == ProviderPermission::FileWrite {
        for scope in scopes {
            if let ExecutionResourceScope::File { path }
            | ExecutionResourceScope::Directory { path } = scope
            {
                evaluate(
                    digest,
                    Action::Write {
                        normalized_path: Path::new(path),
                    },
                )?;
            }
        }
    }
    evaluate(digest, Action::GovernedTool)
}
