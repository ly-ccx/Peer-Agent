//! Engine discovery is local and non-billable. A successful initialization
//! describes the transport independently of authorization to run a turn.
mod approval;
pub use approval::HarnessApproval;
mod admission;
pub use admission::{HarnessRole, RuntimeDenied};
mod claude;
#[cfg(unix)]
pub use claude::{ClaudeCodeHarness, ClaudeTurn};
#[cfg(unix)]
mod private_hook;
#[cfg(unix)]
pub use private_hook::run_helper;
mod checkout;
pub use checkout::WorkerCheckout;
mod codex;
mod driver;
mod process;
mod transcript;
pub use codex::{CodexAppServerHarness, CodexObservation, CodexOperation};
pub use driver::HarnessRuntime;
use peer_protocol::runtime_harness::*;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
pub use transcript::HarnessTranscript;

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
                    && f.runtime_instance_id == "local:peer" =>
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
            RuntimeKind::Acp => Err("runtime_kind_reserved"),
            RuntimeKind::Codex | RuntimeKind::ClaudeCode => {
                let name = if binding.kind == RuntimeKind::Codex {
                    "codex"
                } else {
                    "claude"
                };
                if lookup(name).is_none() {
                    Err("runtime_not_installed")
                } else {
                    match binding.kind {
                        RuntimeKind::Codex => Err("runtime_hard_round_limit_unverified"),
                        _ => Err("runtime_private_approval_unverified"),
                    }
                }
            }
        }
    }
    pub fn list() -> [RuntimeKind; 3] {
        [
            RuntimeKind::Peer,
            RuntimeKind::Codex,
            RuntimeKind::ClaudeCode,
        ]
    }
    pub async fn probe(kind: RuntimeKind) -> RuntimeProbeResult {
        let (program, protocol) = match kind {
            RuntimeKind::Peer => return PeerBuiltinHarness::probe(),
            RuntimeKind::Codex => ("codex", "codex_app_server"),
            RuntimeKind::ClaudeCode => ("claude", "claude_stream_json"),
            RuntimeKind::Acp => ("acp", "acp"),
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
        let probe = async {
            if kind == RuntimeKind::Acp {
                return Err("runtime_kind_reserved");
            }
            let exe = lookup(program).ok_or("runtime_not_installed")?;
            let dir = tempfile::tempdir().map_err(|_| "runtime_probe_directory")?;
            if kind == RuntimeKind::Codex {
                std::fs::create_dir(dir.path().join(".codex"))
                    .map_err(|_| "runtime_probe_directory")?;
            }
            let mut cli = process::ManagedCli::spawn(&exe, &["--version"], dir.path(), dir.path())
                .await
                .map_err(|_| "runtime_spawn_failed")?;
            let version = tokio::time::timeout(Duration::from_millis(300), cli.line(256)).await;
            cli.stop().await.map_err(|_| "runtime_stop_unconfirmed")?;
            let bytes = version
                .map_err(|_| "runtime_probe_timeout")?
                .map_err(|_| "runtime_invalid_version")?;
            let line = std::str::from_utf8(&bytes).map_err(|_| "runtime_invalid_version")?;
            let version = line
                .split_ascii_whitespace()
                .find(|part| {
                    part.split('.').count() >= 3
                        && part.len() <= 48
                        && part.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                })
                .ok_or("runtime_invalid_version")?;
            result.version = Some(version.to_owned());
            match kind {
                RuntimeKind::Codex => {
                    let (_, caps) = tokio::try_join!(
                        codex::handshake(&exe, dir.path()),
                        codex::schema(&exe, dir.path())
                    )?;
                    result.capabilities = Some(caps);
                    result.admission_blockers = codex_blockers(version);
                }
                RuntimeKind::ClaudeCode => {
                    claude::handshake(&exe, dir.path()).await?;
                    result.capabilities = Some(RuntimeCapabilities {
                        supports_direct_chat: true, supports_persistent_thread: true,
                        supports_mid_turn_steer: false, supports_approval_bridge: ApprovalBridge::ReadOnly,
                        supports_mcp_passthrough: false, supports_browser_native:false,
                        supports_resume: true, supports_cancel:true,
                        supports_pre_dispatch_round_limit: false, supports_process_tree_containment: false,
                        quota_source: QuotaSource::Log, models: vec![], efforts:vec![],
                    });
                    result.admission_blockers = [
                        ("runtime_private_approval_unverified","fail_closed_hook","The installed CLI has not demonstrated a blocking command hook on all tool paths."),
                        ("runtime_tree_containment_unverified","process_tree_containment","Containment of all descendant processes has not been verified for this installation."),
                        ("runtime_hard_round_limit_unverified","pre_dispatch_round_limit","The handshake alone does not prove the semantics of the model-round limit."),
                    ].into_iter().map(|(code,capability,reason)| RuntimeAdmissionDiagnostic {
                        code:code.into(),missing_capability:capability.into(),reason:reason.into(),
                    }).collect();
                },
                _ => unreachable!(),
            }
            result.protocol = Some(protocol.into());
            Ok(())
        }
        .await;
        result.diagnostic = probe.err().map(str::to_owned);
        result
    }
}
fn codex_blockers(version: &str) -> Vec<RuntimeAdmissionDiagnostic> {
    let known = version == "0.174.0";
    let mut reasons = vec![RuntimeAdmissionDiagnostic {
        code: "runtime_hard_round_limit_unverified".into(),
        missing_capability: "pre_dispatch_round_limit".into(),
        reason: if known {
            "Codex 0.174.0 exposes token budgets but no enforced model-round ceiling."
        } else {
            "This version has no verified pre-dispatch model-round ceiling."
        }
        .into(),
    }];
    if cfg!(unix) {
        reasons.push(RuntimeAdmissionDiagnostic {
            code: "runtime_tree_containment_unverified".into(),
            missing_capability: "process_tree_containment".into(),
            reason: if known { "Codex shell tools can create a separate Unix session outside the managed process group." }
                else { "Containment of descendants that start a new session is unverified for this version." }.into(),
        });
    }
    reasons
}
fn lookup(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .map(|dir| dir.join(&file))
        .filter_map(|p| p.canonicalize().ok())
        .find(|p| Path::is_file(p))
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
    use std::{fs, os::unix::fs::PermissionsExt};
    use tokio::time::{sleep, timeout};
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
        let exe = fixture(&path);
        codex::handshake(&exe, &path).await.unwrap();
        let mut timings = Vec::new();
        for _ in 0..20 {
            let mut cli = process::ManagedCli::spawn(&exe, &["hold"], &path, &path)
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
        let mut cli = process::ManagedCli::spawn(&path.join("fake-codex"), &["hold"], path, path)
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

#[cfg(all(test, unix))]
mod wire_tests;
