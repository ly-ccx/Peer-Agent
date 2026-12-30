//! Engine discovery is local and non-billable. A successful initialization
//! describes the transport independently of authorization to run a turn.
mod acp;
mod pool;
pub use acp::{
    AcpApprovalBridge, AcpDeniedTargetCategory, AcpEvent, AcpLease, AcpOpened, AcpPermissionDenial,
    AcpReplyBoundary, AcpTimeout, GenericAcpClientDriver, acp_permission_denied_text,
    acp_tool_error, acp_tool_input, acp_tool_name, acp_tool_terminal,
};
#[cfg(test)]
pub(crate) use acp::{acp_test_admit, acp_test_evaluate};
pub use pool::{CodexLease, RuntimePool};
mod approval;
mod authority;
pub use approval::HarnessApproval;
pub use authority::{AuthorityCheck, AuthorityGuard};
mod admission;
pub use admission::{HarnessRole, RuntimeDenied};
mod claude;
#[cfg(test)]
pub(crate) use claude::claude_test_evaluate;
pub use claude::{
    AdmittedClaudeLaunch, ClaudeApprovalBridge, ClaudeObservation, ClaudeStreamJsonDriver,
    run_claude_hook,
};
mod checkout;
pub use checkout::WorkerCheckout;
pub(crate) mod cli_resolve;
mod dependencies;
pub(crate) mod installer;
mod managed_entry;
mod probe_trace;
pub use installer::{
    ArchiveOverride, HostTools, InstallProgress, InstallReceipt, ManagedInstallRequest,
    install_managed_runtime,
};
mod codex;
mod codex_approval;
pub use codex_approval::CodexApprovalBridge;
#[cfg(test)]
pub(crate) use codex_approval::evaluate_for_test as codex_test_evaluate;
mod driver;
mod instance;
pub use instance::{
    AdmittedCodexLaunch, admit_acp_instance, admit_claude_instance, admit_codex_instance,
    admit_direct_instance, admit_direct_instance_with_probe, admit_worker_instance,
    cached_image_input_support, discovered_instances, login_plan, probe_instance,
    record_image_input_support, requires_login, validate_binary_override,
};
mod media;
pub use media::{
    EXTERNAL_MAX_IMAGE_BYTES_CLAUDE, EXTERNAL_MAX_IMAGE_BYTES_DEFAULT, EXTERNAL_MAX_IMAGE_COUNT,
    EXTERNAL_MAX_TOTAL_IMAGE_BYTES, ExternalImageAttachment, MULTIMODAL_FRAME_LIMIT,
    MULTIMODAL_WRITE_TIMEOUT, image_ext_for_external_mime, is_supported_external_image_mime,
    matches_image_magic, max_external_image_bytes,
};
pub(crate) mod permissions;

/// Public read-only wrapper around the runtime protected-path policy so host
/// adapters (e.g. `peer_control_workspace_read` and `commit_task_changes`) reuse
/// the exact same single source of truth.
pub fn is_protected_runtime_path(path: &std::path::Path) -> bool {
    permissions::protected_runtime_path(path)
}
pub use permissions::{
    AcpPermissions, ClaudePermissions, CodexPermissions, RuntimePermissionDecision,
    RuntimePermissionTranslator, RuntimeToolAccess, runtime_file_target,
};
mod launch_resources;
mod managed_cli;
#[cfg(feature = "test-fixtures")]
pub use managed_cli::pin_control_test_harness;
pub use managed_cli::{freeze_core_executable, open_managed_input};
mod control_surface;
pub use control_surface::{ControlPlan, ControlSurfaceMode};
pub use launch_resources::{
    ExternalGatewayRequest, ExternalLaunchResources, drive_managed_engine, revoke_managed_launch,
};
mod process;
pub use process::{WorkerProcesses, worker_process_identity};
mod external_price;
pub mod task;
mod transcript;
pub use external_price::external_price;
pub mod worker;
use cli_resolve::EngineCli;
pub use codex::{
    CodexAppServerHarness, CodexObservation, CodexOperation, CodexTurnFailure, CodexWorkKind,
};
pub use driver::HarnessRuntime;
use peer_protocol::runtime_harness::*;
use std::{sync::LazyLock, time::Duration};
pub use transcript::{HarnessTranscript, UsageReceipt};

// The first process also pays for its interpreter or native CLI cold start.
// A Python .par or a cold Node/uvx launch can spend several seconds before
// `--version` prints. Handshake, schema, and login-shell discovery each have
// their own deadline.
const VERSION_PROBE_BUDGET: Duration = Duration::from_secs(6);

pub struct RuntimeCatalog;

impl RuntimeCatalog {
    /// Resolve the admitted native operation at the host boundary. A legacy
    /// turn has no snapshot. Persisted external or unknown instances can never
    /// reach the native model, even if an upstream preflight changes.
    pub fn native_driver(
        identity: Option<&RuntimeFrozenIdentity>,
    ) -> Result<PeerBuiltinHarness, &'static str> {
        match identity {
            None => Ok(PeerBuiltinHarness { _private: () }),
            Some(f)
                if f.run_runtime_kind == RuntimeKind::Peer
                    && matches!(
                        f.runtime_instance_id.as_str(),
                        "local:peer" | "peer-builtin"
                    ) =>
            {
                Ok(PeerBuiltinHarness { _private: () })
            }
            Some(_) => Err("frozen_runtime_unavailable"),
        }
    }
    pub fn validate_binding(binding: &RuntimeBinding) -> Result<(), &'static str> {
        binding.validate()?;
        match binding.kind {
            RuntimeKind::Peer if binding.profile_override.is_none() => Ok(()),
            RuntimeKind::Peer => Err("runtime_profile_unavailable"),
            RuntimeKind::Acp
                if binding.instance_id.is_some() && binding.profile_override.is_none() =>
            {
                Ok(())
            }
            RuntimeKind::Acp => Err("runtime_instance_required"),
            RuntimeKind::Codex if binding.profile_override.is_none() => Ok(()),
            RuntimeKind::Codex => Err("runtime_profile_unavailable"),
            RuntimeKind::ClaudeCode if binding.profile_override.is_none() => Ok(()),
            RuntimeKind::ClaudeCode => Err("runtime_profile_unavailable"),
        }
    }
    pub fn list() -> [RuntimeKind; 3] {
        [
            RuntimeKind::Peer,
            RuntimeKind::Codex,
            RuntimeKind::ClaudeCode,
        ]
    }
    /// An explicit runtime.probe can pick up changes to shell startup files.
    /// The installation itself is always resolved afresh.
    pub fn refresh_discovery() {
        cli_resolve::refresh_shell_path();
    }

    pub async fn probe(kind: RuntimeKind) -> RuntimeProbeResult {
        let (engine, program, protocol) = match kind {
            RuntimeKind::Peer => return PeerBuiltinHarness::probe(),
            RuntimeKind::Codex => (Some(EngineCli::Codex), "codex", "codex_app_server"),
            RuntimeKind::ClaudeCode => (Some(EngineCli::Claude), "claude", "claude_stream_json"),
            RuntimeKind::Acp => (None, "acp", "acp"),
        };
        let mut result = RuntimeProbeResult {
            kind,
            instance_id: format!("local:{program}"),
            version: None,
            protocol: None,
            capabilities: None,
            diagnostic: None,
            admission_blockers: vec![],
        };
        let probe: Result<(), &'static str> = async {
            let launch = cli_resolve::resolve(engine.ok_or("runtime_kind_reserved")?).await?;
            let dir = tempfile::tempdir().map_err(|_| "runtime_probe_directory")?;
            if kind == RuntimeKind::Codex {
                std::fs::create_dir(dir.path().join(".codex"))
                    .map_err(|_| "runtime_probe_directory")?;
            }
            let bytes = process::ManagedCli::collect(
                &launch,
                &["--version"],
                dir.path(),
                VERSION_PROBE_BUDGET,
                256,
                "runtime_invalid_version",
                process::CliEnvironment::Native,
            )
            .await?;
            let line = std::str::from_utf8(&bytes).map_err(|_| "runtime_invalid_version")?;
            let version = line
                .split_ascii_whitespace()
                .find(|part| is_semver(part))
                .ok_or("runtime_invalid_version")?;
            result.version = Some(version.to_owned());
            result.protocol = Some(protocol.into());
            match kind {
                RuntimeKind::Codex => {
                    // No saved instance was supplied. A blank account directory
                    // must not be reported as the user's available models.
                    codex::schema(&launch, dir.path()).await?;
                    Err("runtime_account_unverified")
                }
                RuntimeKind::ClaudeCode => {
                    claude::verify_version(version)?;
                    Err("runtime_account_unverified")
                }
                _ => unreachable!(),
            }
        }
        .await;
        result.diagnostic = probe.err().map(str::to_owned);
        result
    }
}
fn is_semver(token: &str) -> bool {
    static SEMVER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$",
        ).expect("valid SemVer pattern")
    });
    token.len() <= 48
        && SEMVER.captures(token).is_some_and(|parts| {
            parts.get(4).is_none_or(|prerelease| {
                prerelease.as_str().split('.').all(|part| {
                    part.len() == 1
                        || !part.starts_with('0')
                        || !part.bytes().all(|b| b.is_ascii_digit())
                })
            })
        })
}

pub struct PeerBuiltinHarness {
    _private: (),
}
impl PeerBuiltinHarness {
    fn probe() -> RuntimeProbeResult {
        RuntimeProbeResult {
            kind: RuntimeKind::Peer,
            instance_id: "local:peer".into(),
            version: Some(env!("CARGO_PKG_VERSION").into()),
            protocol: Some("peer".into()),
            capabilities: Some(RuntimeCapabilities {
                supports_direct_chat: true,
                supports_persistent_thread: true,
                supports_mid_turn_steer: true,
                supports_approval_bridge: ApprovalBridge::Host,
                supports_mcp_passthrough: true,
                supports_browser_native: true,
                supports_resume: true,
                supports_cancel: true,
                supports_pre_dispatch_round_limit: true,
                supports_process_tree_containment: true,
                supports_image_input: Some(true),
                quota_source: QuotaSource::Combined,
                models: Vec::new(),
                efforts: Vec::new(),
            }),
            diagnostic: None,
            admission_blockers: vec![],
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
    };
    use tokio::time::{sleep, timeout};
    #[test]
    fn probe_version_requires_a_semver_token() {
        for valid in ["0.174.0", "2.1.0-rc.4", "1.0.0-alpha.1+abc"] {
            assert!(is_semver(valid), "{valid}");
        }
        for invalid in [
            "1.2", "1.2.3.4", "1..2", "01.2.3", "1.2.3-02", "1.2.3+", "...",
        ] {
            assert!(!is_semver(invalid), "{invalid}");
        }
    }

    fn fixture(dir: &Path) -> PathBuf {
        let script = dir.join("fake-codex");
        fs::write(
            &script,
            r#"#!/bin/sh
set -eu
test "${PEER_MODEL_API_KEY-unset}" = unset || exit 1
test "${OPENAI_API_KEY-unset}" = unset || exit 1
test "$HOME" = "$PWD" || exit 1
case "$1" in
app-server)
  test "$#" = 2 && test "$2" = --stdio
  read -r init
  printf '%s\n' '{"id":1,"result":{"userAgent":"offline-codex/1.0"}}'
  read -r ready
  read -r models
  printf '%s\n' '{"id":2,"result":{"data":[],"nextCursor":null}}'
  ;;
hold)
  /bin/sleep 60 &
  printf '%s\n' "$!"
  wait
  ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        script
    }
    #[tokio::test]
    async fn isolated_handshake_and_group_teardown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        let launch = cli_resolve::fixture_launch(&fixture(&path));
        codex::handshake(&launch, &path).await.unwrap();
        let mut timings = Vec::new();
        for _ in 0..20 {
            let mut cli = process::ManagedCli::spawn(&launch, &["hold"], &path, &path)
                .await
                .unwrap();
            let raw = timeout(Duration::from_secs(2), cli.line(30))
                .await
                .unwrap()
                .unwrap();
            let pid = rustix::process::Pid::from_raw(
                std::str::from_utf8(&raw).unwrap().trim().parse().unwrap(),
            )
            .unwrap();
            assert!(rustix::process::test_kill_process(pid).is_ok());
            let start = std::time::Instant::now();
            cli.stop().await.unwrap();
            assert_eq!(
                rustix::process::test_kill_process(pid),
                Err(rustix::io::Errno::SRCH)
            );
            timings.push(start.elapsed().as_micros());
        }
        timings.sort();
        println!("cancel_samples=20 p95_us={} orphans=0", timings[18]);
        assert!(timings[18] <= 500000);
    }

    #[tokio::test]
    async fn core_exit_fixture() {
        let Some(dir) = std::env::var_os("PEER_HARNESS_CRASH_FIXTURE") else {
            return;
        };
        let path = Path::new(&dir);
        let mut cli = process::ManagedCli::spawn(
            &cli_resolve::fixture_launch(&path.join("fake-codex")),
            &["hold"],
            path,
            path,
        )
        .await
        .unwrap();
        let pid = cli.line(30).await.unwrap();
        fs::write(path.join("descendant"), pid).unwrap();
        // The OS closes the private lifetime channel. Destructors do not run.
        std::process::exit(73);
    }
    #[tokio::test]
    async fn abrupt_core_exit_reaps_cli_tree() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        fixture(&path);
        let status = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "harness::tests::core_exit_fixture",
                "--nocapture",
            ])
            .env("PEER_HARNESS_CRASH_FIXTURE", &path)
            .env("PEER_MODEL_API_KEY", "not-for-child")
            .env("OPENAI_API_KEY", "not-for-child")
            .status()
            .await
            .unwrap();
        assert_eq!(status.code(), Some(73));
        let pid = rustix::process::Pid::from_raw(
            fs::read_to_string(path.join("descendant"))
                .unwrap()
                .trim()
                .parse()
                .unwrap(),
        )
        .unwrap();
        timeout(Duration::from_millis(500), async {
            while rustix::process::test_kill_process(pid) != Err(rustix::io::Errno::SRCH) {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn containment_detached_fixture() {
        if std::env::var_os("PEER_RUNTIME_CONTAINMENT_ID").is_none() {
            return;
        }
        rustix::process::setsid().unwrap();
        println!("detached:{}", std::process::id());
        std::future::pending::<()>().await;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn stop_reaps_group_and_marked_detached_descendant() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("containment-fixture");
        let executable = std::env::current_exe().unwrap();
        fs::write(
            &script,
            r#"#!/bin/sh
printf 'main:%s\n' "$$"
/bin/sleep 60 &
printf 'child:%s\n' "$!"
(/bin/sh -c '"$1" --exact harness::tests::containment_detached_fixture --nocapture & exit' sh "$1") &
wait
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let mut cli = process::ManagedCli::spawn(
            &cli_resolve::fixture_launch(&script),
            &[executable.to_str().unwrap()],
            dir.path(),
            dir.path(),
        )
        .await
        .unwrap();
        let mut pids = std::collections::BTreeMap::new();
        timeout(Duration::from_secs(2), async {
            while pids.len() != 3 {
                let bytes = cli.line(4096).await.unwrap();
                let line = std::str::from_utf8(&bytes).unwrap();
                if let Some((role, pid)) = line.split_once(':')
                    && matches!(role, "main" | "child" | "detached")
                {
                    let pid = rustix::process::Pid::from_raw(pid.parse().unwrap()).unwrap();
                    assert!(rustix::process::test_kill_process(pid).is_ok());
                    pids.insert(role.to_owned(), pid);
                }
            }
        })
        .await
        .unwrap();
        let detached = pids["detached"];
        assert_eq!(rustix::process::getpgid(Some(detached)).unwrap(), detached);
        // The intermediate shell exits before Stop. Only the inherited marker
        // can associate this detached process with the managed CLI.
        timeout(Duration::from_secs(1), async {
            loop {
                #[cfg(target_os = "macos")]
                let parent = libproc::proc_pid::pidinfo::<libproc::bsd_info::BSDInfo>(
                    detached.as_raw_pid(),
                    1,
                )
                .unwrap()
                .pbi_ppid as i32;
                #[cfg(target_os = "linux")]
                let parent = {
                    let output = tokio::process::Command::new("/bin/ps")
                        .args(["-o", "ppid=", "-p", &detached.as_raw_pid().to_string()])
                        .output()
                        .await
                        .unwrap();
                    String::from_utf8_lossy(&output.stdout)
                        .trim()
                        .parse::<i32>()
                        .unwrap()
                };
                if parent != pids["main"].as_raw_pid()
                    && rustix::process::getpgid(rustix::process::Pid::from_raw(parent))
                        .is_ok_and(|group| group.as_raw_pid() != cli.group() as i32)
                {
                    break;
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let start = std::time::Instant::now();
        cli.stop().await.unwrap();
        for (role, pid) in pids {
            #[cfg(target_os = "linux")]
            let stopped = || {
                fs::read_to_string(format!("/proc/{}/stat", pid.as_raw_pid())).is_ok_and(|stat| {
                    stat.rsplit_once(") ")
                        .is_some_and(|(_, fields)| fields.starts_with("Z "))
                })
            };
            #[cfg(target_os = "macos")]
            let stopped = || false;
            assert!(
                rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH)
                    || stopped(),
                "{role} is alive"
            );
        }
        let elapsed = start.elapsed();
        println!(
            "containment_stop_ms={} live_processes=0",
            elapsed.as_millis()
        );
        assert!(elapsed <= Duration::from_millis(500), "{elapsed:?}");
    }
    #[tokio::test]
    #[ignore = "installed CLI handshake in isolated homes; zero model requests"]
    async fn installed_codex_probe_p95() {
        let mut samples = Vec::new();
        for _ in 0..20 {
            let start = std::time::Instant::now();
            let observed = RuntimeCatalog::probe(RuntimeKind::Codex).await;
            assert_eq!(
                observed.protocol.as_deref(),
                Some("codex_app_server"),
                "{observed:?}"
            );
            if samples.is_empty() {
                println!("installed_probe={}", serde_json::json!(observed));
            }
            samples.push(start.elapsed().as_micros());
        }
        samples.sort();
        println!(
            "platform={} probe_samples=20 p95_us={}",
            std::env::consts::OS,
            samples[18]
        );
        assert!(samples[18] <= 800000);
    }
}

pub mod turn;
#[cfg(all(test, unix))]
mod wire_tests;
