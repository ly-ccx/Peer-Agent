#![forbid(unsafe_code)]

use peer_sandbox::{
    claude_shell_gate::{
        ClaudeShellAdmission, ClaudeShellAdmissionInput, CredentialIsolation, DenialReason,
        PermissionTier, evaluate_claude_shell_admission,
    },
    egress_proxy::{
        DnsResolution, DomainRule, EgressAuditEvent, EgressDecision, EgressProxy, EgressReason,
        LeaseIdentity, NetworkAuthority, Protocol,
    },
    hooks::{
        Action, HookDecision, HookDefinition, HookFacts, HookFailure, HookLayer, HookPhase,
        HookSnapshot, HookSource, ObservedHelper, PeerLifecycleHooks, Rule, ScanInput,
    },
    sandbox::{SandboxAvailability, SandboxLimitation},
};
use std::{
    future::Future,
    io,
    net::{IpAddr, SocketAddr, SocketAddrV4},
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

#[cfg(target_os = "macos")]
use {
    peer_sandbox::sandbox::{OsExecutionSandbox, ProbeCase, SandboxProbe},
    std::sync::OnceLock,
};

#[cfg(target_os = "macos")]
fn mac_probe() -> &'static SandboxProbe {
    static PROBE: OnceLock<SandboxProbe> = OnceLock::new();
    PROBE.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(OsExecutionSandbox::probe())
    })
}

#[cfg(target_os = "macos")]
fn passed(case: ProbeCase) {
    let probe = mac_probe();
    assert!(probe.passed.contains(&case), "{case:?}: {probe:?}");
}

#[cfg(target_os = "macos")]
#[test]
fn s01_writes_worktree_and_private_tmp() {
    passed(ProbeCase::WritableRoots);
}

#[cfg(target_os = "macos")]
#[test]
fn s02_kernel_denies_outside_write() {
    passed(ProbeCase::OutsideWrite);
}

#[cfg(target_os = "macos")]
#[test]
fn s03_kernel_denies_write_via_external_symlink() {
    passed(ProbeCase::SymlinkWrite);
}

#[cfg(target_os = "macos")]
#[test]
fn s04_kernel_denies_sensitive_reads() {
    passed(ProbeCase::SensitiveRead);
}

#[cfg(target_os = "macos")]
#[test]
fn s05_child_environment_excludes_parent_secrets() {
    passed(ProbeCase::Environment);
}

#[cfg(target_os = "macos")]
#[test]
fn s06_kernel_denies_direct_network() {
    passed(ProbeCase::DirectNetwork);
}

#[tokio::test]
async fn s07_empty_proxy_policy_denies_every_domain() {
    let fixture = ProxyFixture::start(vec![], &[], false).await;
    let reply = get(
        fixture.proxy.addr(),
        "example.com",
        fixture.credential.bearer_header(),
    )
    .await;
    assert!(reply.starts_with("HTTP/1.1 403"));
    assert!(fixture.network.calls.lock().unwrap().is_empty());
    assert_eq!(
        fixture.audit.lock().unwrap()[0].reason,
        EgressReason::DestinationDenied
    );
    fixture.proxy.shutdown().await.unwrap();
}

#[tokio::test]
async fn s08_ip_literals_are_rejected_before_resolution() {
    let fixture = ProxyFixture::start(vec![http_rule()], &["1.1.1.1"], false).await;
    for domain in [
        "127.0.0.1",
        "169.254.169.254",
        "10.0.0.1",
        "[::1]",
        "2130706433",
        "0x7f.0x0.0x0.0x1",
    ] {
        let reply = get(
            fixture.proxy.addr(),
            domain,
            fixture.credential.basic_header(),
        )
        .await;
        assert!(reply.starts_with("HTTP/1.1 403"), "{domain}: {reply}");
    }
    assert!(fixture.network.calls.lock().unwrap().is_empty());
    fixture.proxy.shutdown().await.unwrap();
}

#[tokio::test]
async fn s09_mixed_dns_is_rejected_and_public_dial_is_pinned() {
    for denied in [
        "10.0.0.1",
        "169.254.169.254",
        "127.0.0.1",
        "::ffff:1.1.1.1",
        "fe80::1",
        "fc00::1",
        "100.64.0.9",
    ] {
        let fixture = ProxyFixture::start(vec![http_rule()], &["1.1.1.1", denied], false).await;
        let reply = get(
            fixture.proxy.addr(),
            "example.com",
            fixture.credential.bearer_header(),
        )
        .await;
        assert!(reply.starts_with("HTTP/1.1 403"));
        assert_eq!(*fixture.network.calls.lock().unwrap(), ["example.com."]);
        assert!(fixture.network.routes.lock().unwrap().is_empty());
        assert_eq!(
            fixture.audit.lock().unwrap()[0].reason,
            EgressReason::DnsDenied
        );
        fixture.proxy.shutdown().await.unwrap();
    }

    // Real loopback ingress with an injected DNS/route provider. The audit
    // sink vetoes external dial so the automated suite never contacts a public target.
    let fixture = ProxyFixture::start(vec![http_rule()], &["1.1.1.1"], true).await;
    let reply = get(
        fixture.proxy.addr(),
        "EXAMPLE.com.",
        fixture.credential.bearer_header(),
    )
    .await;
    assert!(reply.is_empty());
    assert_eq!(*fixture.network.calls.lock().unwrap(), ["example.com."]);
    assert_eq!(
        *fixture.network.routes.lock().unwrap(),
        ["1.1.1.1:80".parse().unwrap()]
    );
    let audit = fixture.audit.lock().unwrap().clone();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].decision, EgressDecision::Allowed);
    assert_eq!(audit[0].domain.as_deref(), Some("example.com"));
    assert_eq!(audit[0].port, Some(80));
    fixture.proxy.shutdown().await.unwrap();

    let connect = DomainRule {
        id: 2,
        domain: "example.com".into(),
        protocol: Protocol::HttpsConnect,
        dns_aliases: Vec::new(),
    };
    let fixture = ProxyFixture::start(vec![connect], &["1.1.1.1"], true).await;
    for (sni, ech) in [
        ("different.example", false),
        ("example.com", true),
        ("example.com", false),
    ] {
        let mut session = connect_handshake(&fixture).await;
        session.write_all(&client_hello(sni, ech)).await.unwrap();
        expect_closed(session).await;
    }
    assert_eq!(*fixture.network.calls.lock().unwrap(), ["example.com."]);
    assert_eq!(
        *fixture.network.routes.lock().unwrap(),
        ["1.1.1.1:443".parse().unwrap()]
    );
    let audit = fixture.audit.lock().unwrap().clone();
    assert_eq!(
        audit.iter().map(|event| event.reason).collect::<Vec<_>>(),
        [
            EgressReason::TlsIdentityDenied,
            EgressReason::TlsIdentityDenied,
            EgressReason::PinnedDial,
        ]
    );
    fixture.proxy.shutdown().await.unwrap();
}

#[tokio::test]
async fn s10_proxy_authentication_revocation_and_redaction() {
    let connect = DomainRule {
        id: 2,
        domain: "example.com".into(),
        protocol: Protocol::HttpsConnect,
        dns_aliases: Vec::new(),
    };
    let fixture = ProxyFixture::start(vec![http_rule(), connect], &[], false).await;
    let addr = fixture.proxy.addr();
    for bad in ["", "Bearer injected-secret"] {
        let reply = get(addr, "example.com", bad).await;
        assert!(reply.starts_with("HTTP/1.1 407"));
    }
    let other = ProxyFixture::start(vec![http_rule()], &[], false).await;
    let reply = get(addr, "example.com", other.credential.bearer_header()).await;
    assert!(reply.starts_with("HTTP/1.1 407"));
    let session = connect_handshake(&fixture).await;
    fixture.proxy.revoke();
    expect_closed(session).await;
    assert!(!fixture.credential.is_live_for(identity(), addr));
    let reply = get(addr, "example.com", fixture.credential.bearer_header()).await;
    assert!(reply.starts_with("HTTP/1.1 403"));
    let report = format!("{:?}", fixture.audit.lock().unwrap());
    for secret in [
        "injected-secret",
        "query-canary",
        "header-canary",
        fixture.credential.bearer_header(),
        fixture.credential.basic_header(),
    ] {
        assert!(!report.contains(secret));
    }
    assert!(fixture.network.calls.lock().unwrap().is_empty());
    fixture.proxy.shutdown().await.unwrap();
    assert!(TcpStream::connect(addr).await.is_err());
    other.proxy.shutdown().await.unwrap();
}

#[test]
fn s11_five_phases_are_deterministic_and_monotonic() {
    for phase in phases() {
        let base = HookSnapshot::reviewed(
            5,
            [
                (
                    HookSource::BotPolicyReviewed,
                    vec![definition(
                        2,
                        phase,
                        HookLayer::BotPolicy,
                        Rule::RequireHelperReceipt,
                    )],
                ),
                (
                    HookSource::GlobalReadOnly,
                    vec![definition(1, phase, HookLayer::GlobalReadOnly, Rule::Deny)],
                ),
            ],
        )
        .unwrap();
        let receipts = [(
            2,
            ObservedHelper::Exited {
                code: 0,
                stdout: br#"{"decision":"pass"}"#,
            },
        )];
        let input = facts(action(phase), &receipts);
        let verdict = PeerLifecycleHooks::evaluate(phase, &input, &base, BUDGET, |_| Ok(()));
        assert_eq!(verdict.decision, HookDecision::Deny);
        assert_eq!(verdict.rule_id, Some(1));
        assert_eq!(
            verdict.original_receipt_committed,
            phase == HookPhase::PostToolUse
        );
        let reactive = PeerLifecycleHooks::evaluate(phase, &input, &base, BUDGET, |_| Ok(()));
        assert_eq!(verdict, reactive);
    }
}

#[test]
fn s12_hook_failures_block_every_phase() {
    for phase in phases() {
        let snapshot = HookSnapshot::reviewed(
            5,
            [(
                HookSource::GlobalReadOnly,
                vec![definition(
                    1,
                    phase,
                    HookLayer::GlobalReadOnly,
                    Rule::RequireHelperReceipt,
                )],
            )],
        )
        .unwrap();
        for (observation, failure) in [
            (ObservedHelper::TimedOut, HookFailure::Timeout),
            (ObservedHelper::Crashed, HookFailure::HelperCrash),
            (ObservedHelper::Cancelled, HookFailure::Cancelled),
            (
                ObservedHelper::Exited {
                    code: 1,
                    stdout: br#"{"decision":"pass"}"#,
                },
                HookFailure::HelperExit,
            ),
            (
                ObservedHelper::Exited {
                    code: 0,
                    stdout: b"malformed",
                },
                HookFailure::InvalidHelperOutput,
            ),
        ] {
            let mut audit = Vec::new();
            let receipts = [(1, observation)];
            let verdict = PeerLifecycleHooks::evaluate(
                phase,
                &facts(action(phase), &receipts),
                &snapshot,
                BUDGET,
                |event| {
                    audit.push(event.clone());
                    Ok(())
                },
            );
            assert_eq!(verdict.decision, HookDecision::Deny);
            assert_eq!(verdict.failure, Some(failure));
            assert_eq!(
                verdict.original_receipt_committed,
                phase == HookPhase::PostToolUse
            );
            assert_eq!(audit, [verdict]);
        }
        let receipts = [(
            1,
            ObservedHelper::Exited {
                code: 0,
                stdout: br#"{"decision":"pass"}"#,
            },
        )];
        let verdict = PeerLifecycleHooks::evaluate(
            phase,
            &facts(action(phase), &receipts),
            &snapshot,
            BUDGET,
            |_| Err(io::Error::other("audit unavailable")),
        );
        assert_eq!(verdict.decision, HookDecision::Deny);
        assert_eq!(verdict.failure, Some(HookFailure::AuditUnavailable));
    }
}

#[test]
fn s13_untrusted_hook_injection_is_rejected() {
    let fake = definition(
        1,
        HookPhase::PreDispatch,
        HookLayer::GlobalReadOnly,
        Rule::Deny,
    );
    for source in [HookSource::Untrusted, HookSource::BotPolicyReviewed] {
        let result = HookSnapshot::reviewed(5, [(source, vec![fake.clone()])]);
        assert_eq!(
            result.err(),
            Some(if source == HookSource::Untrusted {
                HookFailure::UntrustedSource
            } else {
                HookFailure::InvalidSnapshot
            })
        );
    }
}

#[test]
fn s14_builtin_guards_protect_paths_commands_and_commit_content() {
    let snapshot = HookSnapshot::reviewed(5, []).unwrap();
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path().canonicalize().unwrap();
    let sensitive_paths =
        [".git/hooks/pre-commit", ".ssh/conf", "SOUL.md"].map(|path| root.join(path));
    let check = |phase, action, failure| {
        let verdict =
            PeerLifecycleHooks::evaluate(phase, &facts(action, &[]), &snapshot, BUDGET, |_| Ok(()));
        assert_eq!(verdict.failure, failure);
    };
    for path in &sensitive_paths {
        check(
            HookPhase::PreToolUse,
            Action::Write {
                normalized_path: path,
            },
            Some(HookFailure::SensitivePath),
        );
    }
    for (program, argv) in [
        ("rm", &["-rf", "/"][..]),
        ("git", &["push", "--force", "origin", "main"][..]),
        ("git", &["reset", "--hard"][..]),
    ] {
        check(
            HookPhase::PreToolUse,
            Action::Execute {
                program,
                argv,
                destructive_grant: false,
            },
            Some(HookFailure::DestructiveCommand),
        );
    }
    let secret = &[b"-----BEGIN OPENSSH PRIVATE KEY-----".as_slice()];
    check(
        HookPhase::PreCommit,
        Action::Commit {
            candidate: ScanInput::Frozen(secret),
            gate_verified: true,
        },
        Some(HookFailure::SecretDetected),
    );
    check(
        HookPhase::PreHandoff,
        Action::Handoff {
            candidate: ScanInput::Frozen(secret),
        },
        Some(HookFailure::SecretDetected),
    );
    check(
        HookPhase::PreCommit,
        Action::Commit {
            candidate: ScanInput::Frozen(&[b"ordinary"]),
            gate_verified: false,
        },
        Some(HookFailure::CommitGate),
    );
    check(
        HookPhase::PreCommit,
        Action::Commit {
            candidate: ScanInput::Frozen(&[b"ordinary"]),
            gate_verified: true,
        },
        None,
    );
}

#[test]
fn s15_claude_needs_every_fact_and_probe_confirms_stop() {
    let verified = SandboxAvailability::VerifiedFull;
    let facts = || ClaudeShellAdmissionInput {
        permission: PermissionTier::Ask,
        sandbox: &verified,
        worktree_verified: true,
        private_approval_bridge_verified: true,
        egress_binding_verified: true,
        credentials: CredentialIsolation::VerifiedWithoutPlaintext,
        single_use_launch_ticket_verified: true,
    };
    assert_eq!(
        evaluate_claude_shell_admission(&facts()),
        ClaudeShellAdmission::Allowed
    );
    let windows = peer_sandbox::sandbox::windows_availability();
    assert_eq!(
        windows,
        SandboxAvailability::PartialOrUnavailable {
            reason: SandboxLimitation::WindowsJobOnly
        }
    );
    for (input, reason) in [
        (
            ClaudeShellAdmissionInput {
                permission: PermissionTier::ReadOnly,
                ..facts()
            },
            DenialReason::PermissionTier,
        ),
        (
            ClaudeShellAdmissionInput {
                permission: PermissionTier::FullAccess,
                ..facts()
            },
            DenialReason::PermissionTier,
        ),
        (
            ClaudeShellAdmissionInput {
                sandbox: &windows,
                ..facts()
            },
            DenialReason::SandboxUnavailable,
        ),
        (
            ClaudeShellAdmissionInput {
                worktree_verified: false,
                ..facts()
            },
            DenialReason::WorktreeUnverified,
        ),
        (
            ClaudeShellAdmissionInput {
                private_approval_bridge_verified: false,
                ..facts()
            },
            DenialReason::PrivateApprovalBridgeUnavailable,
        ),
        (
            ClaudeShellAdmissionInput {
                egress_binding_verified: false,
                ..facts()
            },
            DenialReason::EgressUnverified,
        ),
        (
            ClaudeShellAdmissionInput {
                credentials: CredentialIsolation::Unverified,
                ..facts()
            },
            DenialReason::CredentialIsolationUnverified,
        ),
        (
            ClaudeShellAdmissionInput {
                single_use_launch_ticket_verified: false,
                ..facts()
            },
            DenialReason::LaunchTicketUnverified,
        ),
    ] {
        assert_eq!(
            evaluate_claude_shell_admission(&input),
            ClaudeShellAdmission::Denied(reason)
        );
    }
    assert_eq!(
        evaluate_claude_shell_admission(&ClaudeShellAdmissionInput {
            permission: PermissionTier::AutoWorkspace,
            credentials: CredentialIsolation::VerifiedGateway,
            ..facts()
        }),
        ClaudeShellAdmission::Allowed
    );
    #[cfg(target_os = "macos")]
    {
        passed(ProbeCase::ForkDenied);
        passed(ProbeCase::Timeout);
        passed(ProbeCase::Cancel);
        assert_eq!(
            mac_probe().availability,
            SandboxAvailability::PartialOrUnavailable {
                reason: SandboxLimitation::SeatbeltSingleProcessOnly,
            }
        );
    }
}

const BUDGET: Duration = Duration::from_millis(250);

fn phases() -> [HookPhase; 5] {
    use HookPhase::*;
    [PreDispatch, PreToolUse, PostToolUse, PreCommit, PreHandoff]
}

fn action(phase: HookPhase) -> Action<'static> {
    match phase {
        HookPhase::PreDispatch => Action::Dispatch,
        HookPhase::PreToolUse => Action::Execute {
            program: "ls",
            argv: &[],
            destructive_grant: false,
        },
        HookPhase::PostToolUse => Action::ToolSettled {
            original_receipt_committed: true,
            output: b"ordinary",
        },
        HookPhase::PreCommit => Action::Commit {
            candidate: ScanInput::Frozen(&[b"ordinary"]),
            gate_verified: true,
        },
        HookPhase::PreHandoff => Action::Handoff {
            candidate: ScanInput::Frozen(&[b"ordinary"]),
        },
    }
}

fn facts<'a>(
    action: Action<'a>,
    helper_receipts: &'a [(u32, ObservedHelper<'a>)],
) -> HookFacts<'a> {
    HookFacts {
        run_id: 1,
        attempt_id: 2,
        lease_epoch: 3,
        effect_id: 4,
        action_digest: [7; 32],
        policy_revision: 5,
        action,
        helper_receipts,
    }
}

fn definition(id: u32, phase: HookPhase, layer: HookLayer, rule: Rule) -> HookDefinition {
    HookDefinition {
        id,
        phase,
        layer,
        priority: 0,
        rule,
    }
}

fn identity() -> LeaseIdentity {
    LeaseIdentity {
        run_id: 1,
        attempt_id: 2,
        lease_epoch: 3,
        policy_revision: 4,
    }
}

fn http_rule() -> DomainRule {
    DomainRule {
        id: 1,
        domain: "example.com".to_owned(),
        protocol: Protocol::Http,
        dns_aliases: Vec::new(),
    }
}

struct LocalNetworkFacts {
    addresses: Vec<IpAddr>,
    calls: Mutex<Vec<String>>,
    routes: Mutex<Vec<SocketAddr>>,
}

impl NetworkAuthority for LocalNetworkFacts {
    fn resolve_absolute(
        &self,
        fqdn: String,
    ) -> Pin<Box<dyn Future<Output = io::Result<DnsResolution>> + Send + '_>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(fqdn);
            Ok(DnsResolution {
                addresses: self.addresses.clone(),
                aliases: Vec::new(),
            })
        })
    }

    fn is_public_route(
        &self,
        addr: SocketAddr,
    ) -> Pin<Box<dyn Future<Output = io::Result<bool>> + Send + '_>> {
        Box::pin(async move {
            self.routes.lock().unwrap().push(addr);
            Ok(true)
        })
    }
}

struct ProxyFixture {
    proxy: EgressProxy,
    credential: peer_sandbox::egress_proxy::ProxyCredentials,
    network: Arc<LocalNetworkFacts>,
    audit: Arc<Mutex<Vec<EgressAuditEvent>>>,
}

impl ProxyFixture {
    async fn start(rules: Vec<DomainRule>, addresses: &[&str], veto_dial: bool) -> Self {
        let network = Arc::new(LocalNetworkFacts {
            addresses: addresses.iter().map(|addr| addr.parse().unwrap()).collect(),
            calls: Mutex::default(),
            routes: Mutex::default(),
        });
        let audit = Arc::new(Mutex::new(Vec::new()));
        let sink = audit.clone();
        let mut proxy = EgressProxy::bind(
            identity(),
            Duration::from_secs(30),
            rules,
            network.clone(),
            move |event| {
                sink.lock().unwrap().push(event.clone());
                if veto_dial && event.decision == EgressDecision::Allowed {
                    return Err(io::Error::other("fixture forbids external dial"));
                }
                Ok(())
            },
        )
        .await
        .unwrap();
        let credential = proxy.take_credentials().unwrap();
        assert!(proxy.take_credentials().is_none());
        assert!(credential.is_live_for(identity(), proxy.addr()));
        Self {
            proxy,
            credential,
            network,
            audit,
        }
    }
}

async fn get(addr: SocketAddrV4, host: &str, authorization: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let proxy_auth = if authorization.is_empty() {
        String::new()
    } else {
        format!("Proxy-Authorization: {authorization}\r\n")
    };
    let input = format!(
        "GET http://{host}/?query-canary HTTP/1.1\r\nHost: {host}\r\n{proxy_auth}Cookie: header-canary\r\n\r\n"
    );
    stream.write_all(input.as_bytes()).await.unwrap();
    let mut response = String::new();
    tokio::time::timeout(Duration::from_secs(3), stream.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    response
}

async fn connect_handshake(fixture: &ProxyFixture) -> TcpStream {
    let mut stream = TcpStream::connect(fixture.proxy.addr()).await.unwrap();
    let request = format!(
        "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nProxy-Authorization: {}\r\n\r\n",
        fixture.credential.bearer_header()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let expected = b"HTTP/1.1 200 Connection Established\r\n\r\n";
    let mut reply = vec![0; expected.len()];
    tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut reply))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply, expected);
    stream
}

async fn expect_closed(mut stream: TcpStream) {
    let mut data = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut data))
        .await
        .unwrap()
        .unwrap();
    assert!(data.is_empty());
}

fn client_hello(domain: &str, ech: bool) -> Vec<u8> {
    let encoded_len = |size| u16::try_from(size).unwrap().to_be_bytes();
    let mut extensions = Vec::new();
    extensions.extend_from_slice(&0u16.to_be_bytes());
    extensions.extend_from_slice(&encoded_len(domain.len() + 5));
    extensions.extend_from_slice(&encoded_len(domain.len() + 3));
    extensions.push(0);
    extensions.extend_from_slice(&encoded_len(domain.len()));
    extensions.extend_from_slice(domain.as_bytes());
    if ech {
        extensions.extend_from_slice(&[0xfe, 0x0d, 0, 0]);
    }
    let mut hello = vec![3, 3];
    hello.extend_from_slice(&[0; 32]);
    hello.extend_from_slice(&[0, 0, 2, 0x13, 1, 1, 0]);
    hello.extend_from_slice(&encoded_len(extensions.len()));
    hello.extend_from_slice(&extensions);
    let mut record = vec![22, 3, 3];
    record.extend_from_slice(&encoded_len(hello.len() + 4));
    record.extend_from_slice(&[1, 0]);
    record.extend_from_slice(&encoded_len(hello.len()));
    record.extend_from_slice(&hello);
    record
}
