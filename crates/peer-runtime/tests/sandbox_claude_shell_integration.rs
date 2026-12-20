#![forbid(unsafe_code)]

use peer_runtime::{
    CancellationToken,
    harness::RuntimePermissionTranslator,
    sandbox_runtime::{
        Action, HookPhase, LifecycleIdentity, RuntimeSandboxFacade, ScanInput, digest,
    },
};
use peer_sandbox::{
    claude_shell_gate::{
        ClaudeShellAdmission, ClaudeShellAdmissionInput, CredentialIsolation, DenialReason,
        PermissionTier, evaluate_claude_shell_admission,
    },
    sandbox::{SandboxAvailability, SandboxLimitation},
};

#[tokio::test]
async fn live_probe_and_claude_permissions_close_native_shell() {
    for (permission, denied) in [
        (
            RuntimePermissionTranslator::ReadOnly,
            "runtime_shell_permission_tier_denied",
        ),
        (
            RuntimePermissionTranslator::Ask,
            "runtime_sandbox_unavailable",
        ),
        (
            RuntimePermissionTranslator::AutoWorkspace,
            "runtime_sandbox_unavailable",
        ),
        (
            RuntimePermissionTranslator::FullAccess,
            "runtime_shell_permission_tier_denied",
        ),
    ] {
        let status = RuntimeSandboxFacade::status(permission).await;
        assert_eq!(status["claudeShell"]["enabled"], false);
        assert_eq!(status["claudeShell"]["denialReason"], denied);
        assert_eq!(
            status["claudeShell"]["checks"].as_object().unwrap().len(),
            6
        );
        assert_eq!(status["managedShell"]["available"], false);
        let permissions = permission.claude();
        assert_eq!(permissions.permission_mode, "dontAsk");
        assert_eq!(permissions.allowed_tools, "");
        assert!(
            !permissions
                .tools
                .split(',')
                .any(|allowed| matches!(allowed, "PowerShell" | "NotebookEdit"))
        );
        assert!(
            permissions
                .disallowed_tools
                .split(',')
                .any(|denied| denied == "PowerShell")
        );
        assert!(
            permissions
                .disallowed_tools
                .split(',')
                .any(|denied| denied == "NotebookEdit")
        );
        if permission == RuntimePermissionTranslator::ReadOnly {
            assert!(
                !permissions
                    .tools
                    .split(',')
                    .any(|allowed| allowed == "Bash")
            );
            assert!(
                permissions
                    .disallowed_tools
                    .split(',')
                    .any(|denied| denied == "Bash")
            );
            assert!(!permissions.allows_bash_command("echo ok"));
            assert!(!permissions.admits_bash_for_approval("echo ok"));
        } else {
            assert!(
                permissions
                    .tools
                    .split(',')
                    .any(|allowed| allowed == "Bash")
            );
            assert!(
                !permissions
                    .disallowed_tools
                    .split(',')
                    .any(|denied| denied == "Bash")
            );
            assert!(!permissions.allows_bash_command("cat .env"));
            assert!(!permissions.allows_bash_command("cat ~/.ssh/id_rsa"));
            assert!(!permissions.admits_bash_for_approval("cat .env"));
            assert!(!permissions.admits_bash_for_approval("cat ~/.ssh/id_rsa"));
            if permission == RuntimePermissionTranslator::FullAccess {
                assert!(permissions.allows_bash_command("df -h"));
                assert!(!permissions.admits_bash_for_approval("df -h"));
            } else {
                assert!(!permissions.allows_bash_command("df -h"));
                assert!(permissions.admits_bash_for_approval("df -h"));
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn seatbelt_component_attests_only_the_single_process_profile() {
    use peer_sandbox::sandbox::{OsExecutionSandbox, ProbeCase};
    let probe = OsExecutionSandbox::probe().await;
    assert_eq!(
        probe.availability,
        SandboxAvailability::PartialOrUnavailable {
            reason: SandboxLimitation::SeatbeltSingleProcessOnly,
        }
    );
    let stop = probe
        .cancel_stop_micros
        .expect("measured isolated cancellation");
    println!("Seatbelt sealed process cancellation: {stop} µs");
    assert!(stop < 500_000);
    for case in [
        ProbeCase::WritableRoots,
        ProbeCase::OutsideWrite,
        ProbeCase::SymlinkWrite,
        ProbeCase::SensitiveRead,
        ProbeCase::Environment,
        ProbeCase::DirectNetwork,
        ProbeCase::ForkDenied,
        ProbeCase::Timeout,
        ProbeCase::Cancel,
    ] {
        assert!(probe.passed.contains(&case), "{case:?}");
    }
}

#[test]
fn only_explicit_fixture_evidence_satisfies_all_claude_conditions() {
    let unavailable = SandboxAvailability::Unavailable {
        reason: SandboxLimitation::LauncherUnavailable,
    };
    let verified = || ClaudeShellAdmissionInput {
        permission: PermissionTier::Ask,
        sandbox: &SandboxAvailability::VerifiedFull,
        worktree_verified: true,
        private_approval_bridge_verified: true,
        egress_binding_verified: true,
        credentials: CredentialIsolation::VerifiedGateway,
        single_use_launch_ticket_verified: true,
    };
    assert_eq!(
        evaluate_claude_shell_admission(&verified()),
        ClaudeShellAdmission::Allowed
    );
    for (input, reason) in [
        (
            ClaudeShellAdmissionInput {
                permission: PermissionTier::ReadOnly,
                ..verified()
            },
            DenialReason::PermissionTier,
        ),
        (
            ClaudeShellAdmissionInput {
                sandbox: &unavailable,
                ..verified()
            },
            DenialReason::SandboxUnavailable,
        ),
        (
            ClaudeShellAdmissionInput {
                worktree_verified: false,
                ..verified()
            },
            DenialReason::WorktreeUnverified,
        ),
        (
            ClaudeShellAdmissionInput {
                private_approval_bridge_verified: false,
                ..verified()
            },
            DenialReason::PrivateApprovalBridgeUnavailable,
        ),
        (
            ClaudeShellAdmissionInput {
                egress_binding_verified: false,
                ..verified()
            },
            DenialReason::EgressUnverified,
        ),
        (
            ClaudeShellAdmissionInput {
                credentials: CredentialIsolation::Unverified,
                ..verified()
            },
            DenialReason::CredentialIsolationUnverified,
        ),
        (
            ClaudeShellAdmissionInput {
                single_use_launch_ticket_verified: false,
                ..verified()
            },
            DenialReason::LaunchTicketUnverified,
        ),
    ] {
        assert_eq!(
            evaluate_claude_shell_admission(&input),
            ClaudeShellAdmission::Denied(reason)
        );
    }
}

#[test]
fn runtime_hook_denials_preserve_settlement_and_leave_receipts() {
    let home = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let secret: &[u8] = b"-----BEGIN PRIVATE KEY-----";
    let protected = home.path().join(".git/hooks/protected");
    let objects = [secret];
    let mut run = std::collections::BTreeSet::new();
    let check = |phase, action| {
        RuntimeSandboxFacade::check_hook(
            home.path(),
            LifecycleIdentity {
                run: "run",
                attempt: "attempt",
                lease: "lease",
                effect: "effect",
            },
            phase,
            digest(b"frozen action"),
            action,
            &cancel,
        )
    };
    check(HookPhase::PreDispatch, Action::Dispatch).unwrap();
    assert!(
        check(
            HookPhase::PreToolUse,
            Action::Execute {
                program: "git",
                argv: &["reset", "--hard"],
                destructive_grant: false
            }
        )
        .is_err()
    );
    assert!(
        check(
            HookPhase::PreToolUse,
            Action::Write {
                normalized_path: &protected
            }
        )
        .is_err()
    );
    assert!(
        check(
            HookPhase::PreCommit,
            Action::Commit {
                candidate: ScanInput::Frozen(&objects),
                gate_verified: true
            }
        )
        .is_err()
    );
    assert!(
        check(
            HookPhase::PreHandoff,
            Action::Handoff {
                candidate: ScanInput::Unavailable
            }
        )
        .is_err()
    );
    assert_eq!(
        check(
            HookPhase::PostToolUse,
            Action::ToolSettled {
                original_receipt_committed: true,
                output: secret
            }
        ),
        Err("post_hook_blocked")
    );
    for dir in std::fs::read_dir(home.path().join("runtime-sandbox-receipts")).unwrap() {
        for file in std::fs::read_dir(dir.unwrap().path()).unwrap() {
            let bytes = std::fs::read(file.unwrap().path()).unwrap();
            assert!(!bytes.windows(secret.len()).any(|window| window == secret));
            let receipt: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if receipt["phase"] == "post_tool_use" {
                assert_eq!(receipt["decision"], "deny");
                assert_eq!(receipt["original_receipt_committed"], true);
            }
            run.insert(receipt["phase"].as_str().unwrap().to_owned());
        }
    }
    assert_eq!(run.len(), 5);
}

#[tokio::test]
async fn real_gateway_and_deny_all_egress_revoke_the_verified_full_fixture() {
    use peer_runtime::gateway_bridge::{
        GatewayAuditEvent, GatewayLeaseSpec, GatewayObserver, GatewayProtocol, GatewayUsageEvent,
        GrantIdentity, LoopbackGatewayBridge, UpstreamKeyVault, VaultUnavailable,
    };
    use peer_sandbox::egress_proxy::{DnsResolution, EgressProxy, LeaseIdentity, NetworkAuthority};
    use std::{future::Future, io, net::SocketAddr, pin::Pin, sync::Arc, time::Duration};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use zeroize::Zeroizing;

    struct NoNetwork;
    impl NetworkAuthority for NoNetwork {
        fn resolve_absolute(
            &self,
            _: String,
        ) -> Pin<Box<dyn Future<Output = io::Result<DnsResolution>> + Send + '_>> {
            Box::pin(async { panic!("empty egress policy must deny before DNS") })
        }

        fn is_public_route(
            &self,
            _: SocketAddr,
        ) -> Pin<Box<dyn Future<Output = io::Result<bool>> + Send + '_>> {
            Box::pin(async { panic!("empty egress policy must deny before dialing") })
        }
    }
    struct FixtureVault;
    const SYNTHETIC_KEY: &str = "upstream-key-available-only-in-the-vault";

    #[async_trait::async_trait]
    impl UpstreamKeyVault for FixtureVault {
        async fn upstream_key(
            &self,
            _: &str,
            _: &CancellationToken,
        ) -> Result<Option<Zeroizing<String>>, VaultUnavailable> {
            Ok(Some(Zeroizing::new(SYNTHETIC_KEY.into())))
        }
    }
    struct Observer;
    impl GatewayObserver for Observer {
        fn audit(&self, _: GatewayAuditEvent<'_>) {}
        fn usage(&self, _: GatewayUsageEvent) {}
    }

    let gateway = LoopbackGatewayBridge::bind(Arc::new(FixtureVault), Arc::new(Observer))
        .await
        .unwrap();
    let authority = GrantIdentity {
        lease_id: "fixture-lease".into(),
        run_id: "fixture-run".into(),
        attempt_id: "fixture-attempt".into(),
        instance_id: "fixture-claude".into(),
    };
    let protocol = GatewayProtocol::AnthropicCompatible;
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ttl = Duration::from_secs(5);
    let grant = gateway
        .issue_grant(GatewayLeaseSpec {
            identity: authority.clone(),
            allowed_models: ["fixture".into()].into(),
            protocol,
            upstream_api_root: format!("http://{}", upstream.local_addr().unwrap())
                .parse()
                .unwrap(),
            provider_id: "fixture-vault".into(),
            ttl,
            burst: 1,
            requests_per_minute: 1,
        })
        .unwrap();
    assert!(grant.is_live_for(&authority, protocol));
    assert!(
        grant
            .build_child_env()
            .iter()
            .all(|(_, value)| !value.contains(SYNTHETIC_KEY))
    );
    let identity = LeaseIdentity {
        run_id: 1,
        attempt_id: 2,
        lease_epoch: 3,
        policy_revision: 4,
    };
    let mut egress = EgressProxy::bind(identity, ttl, vec![], Arc::new(NoNetwork), |_| Ok(()))
        .await
        .unwrap();
    let credential = egress.take_credentials().unwrap();
    let mut connection = tokio::net::TcpStream::connect(egress.addr()).await.unwrap();
    let request = format!(
        "CONNECT example.test:443 HTTP/1.1\r\nHost: example.test:443\r\nProxy-Authorization: {}\r\n\r\n",
        credential.basic_header()
    );
    connection.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    tokio::time::timeout(
        Duration::from_secs(1),
        connection.read_to_string(&mut reply),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");

    let checked = || ClaudeShellAdmissionInput {
        permission: PermissionTier::Ask,
        sandbox: &SandboxAvailability::VerifiedFull,
        worktree_verified: true,
        private_approval_bridge_verified: true,
        egress_binding_verified: credential.is_live_for(identity, egress.addr()),
        credentials: if grant.is_live_for(&authority, protocol) {
            CredentialIsolation::VerifiedGateway
        } else {
            CredentialIsolation::Unverified
        },
        single_use_launch_ticket_verified: true,
    };
    assert_eq!(
        evaluate_claude_shell_admission(&checked()),
        ClaudeShellAdmission::Allowed
    );
    assert!(gateway.revoke_lease(&authority.lease_id));
    assert_eq!(
        evaluate_claude_shell_admission(&checked()),
        ClaudeShellAdmission::Denied(DenialReason::CredentialIsolationUnverified)
    );
    egress.revoke();
    assert_eq!(
        evaluate_claude_shell_admission(&checked()),
        ClaudeShellAdmission::Denied(DenialReason::EgressUnverified)
    );
    egress.shutdown().await.unwrap();
}
