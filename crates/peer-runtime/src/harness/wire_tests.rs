use super::{
    ClaudeCodeHarness, ClaudeTurn, CodexAppServerHarness, CodexObservation as Event,
    CodexOperation as Op, CodexTurnFailure, CodexWorkKind, HarnessRuntime,
};
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

fn install(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let exe = dir.join(name);
    fs::write(&exe, contents).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    exe
}
fn identity(kind: RuntimeKind) -> RuntimeFrozenIdentity {
    RuntimeFrozenIdentity {
        run_runtime_kind: kind,
        runtime_instance_id: "local:fixture".into(),
        instance_config_fingerprint: None,
        model_provider_id: None,
        model: Some("fixture".into()),
        effort: None,
        profile_revision: None,
        account_scope: None,
        account_usage_revision: None,
        worktree_id: None,
        run_id: "run".into(),
        turn_id: "turn".into(),
        attempt_id: "attempt".into(),
    }
}
fn conversation(home: &Path) -> String {
    peer_store::ConversationStore::new(home)
        .create_with_model(
            &peer_store::NewConversation {
                title: "Fixture",
                workspace_path: None,
                mode: "chat",
                created_at: "2026-12-05T00:00:00Z",
            },
            None,
            None,
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}
#[test]
fn frozen_external_attempt_cannot_use_the_native_model() {
    assert!(super::RuntimeCatalog::native_driver(None).is_ok());
    let mut frozen = identity(RuntimeKind::Codex);
    assert!(super::RuntimeCatalog::native_driver(Some(&frozen)).is_err());
    frozen.run_runtime_kind = RuntimeKind::Peer;
    assert!(super::RuntimeCatalog::native_driver(Some(&frozen)).is_err());
    frozen.runtime_instance_id = "local:peer".into();
    assert!(super::RuntimeCatalog::native_driver(Some(&frozen)).is_ok());
}
#[tokio::test]
async fn codex_duplex_approval_steer_interrupt_and_unknown_effect() {
    let dir = tempfile::tempdir().unwrap();
    let scope = dir.path().canonicalize().unwrap();
    let exe = install(
        &scope,
        "codex",
        include_str!("../../tests/fixtures/harness-codex.py"),
    );
    for mode in ["normal", "disconnect"] {
        let conversation = conversation(&scope);
        let transcript = || {
            super::HarnessTranscript::new(
                &scope,
                &conversation,
                "bot",
                None,
                super::HarnessRole::Direct,
            )
        };
        let mut h = CodexAppServerHarness::connect(
            &super::cli_resolve::fixture_launch(&exe),
            &scope,
            &scope,
        )
        .await
        .unwrap();
        assert!(matches!(
            h.drive(Op::Open {
                model: Some("fixture".into()),
                resume: (mode == "disconnect").then(|| "t".into())
            })
            .await,
            Ok(Event::Thread { .. })
        ));
        let start = h
            .drive(Op::Start {
                identity: Box::new(identity(RuntimeKind::Codex)),
                transcript: Box::new(transcript()),
                input: mode.into(),
            })
            .await;
        if mode == "disconnect" {
            assert_eq!(start, Err("runtime_attempt_effect_unknown"));
            assert_eq!(h.unresolved_attempt().unwrap().attempt_id, "attempt");
            assert_eq!(h.drive(Op::Next).await, Err("runtime_session_closed"));
            drop(h);
            let frozen = identity(RuntimeKind::Codex);
            assert_eq!(
                transcript().receipt(&frozen).unwrap().unwrap()["phase"],
                "dispatch"
            );
            assert_eq!(
                transcript().begin(&frozen, "t"),
                Err("runtime_attempt_previously_dispatched")
            );
            continue;
        }
        assert_eq!(start, Ok(Event::Turn("u".into())));
        assert_eq!(h.drive(Op::Steer("update".into())).await, Ok(Event::Ack));
        assert_eq!(
            h.drive(Op::Next).await,
            Ok(Event::Delta("candidate".into()))
        );
        assert_eq!(
            h.drive(Op::Next).await,
            Ok(Event::ReasoningSummaryDelta {
                item_id: "reason".into(),
                summary_index: 2,
                delta: "summary".into(),
            })
        );
        let Event::Usage(usage) = h.drive(Op::Next).await.unwrap() else {
            panic!("missing usage observation")
        };
        assert_eq!(usage["last"]["inputTokens"], 3);
        assert_eq!(usage["last"]["cachedInputTokens"], 2);
        assert_eq!(usage["last"]["outputTokens"], 1);
        assert_eq!(usage["total"]["totalTokens"], 34);
        assert!(matches!(h.drive(Op::Next).await, Ok(Event::RateLimits(_))));
        assert!(matches!(
            h.drive(Op::Next).await,
            Ok(Event::Item {
                completed: false,
                ..
            })
        ));
        let Event::Approval { ticket, .. } = h.drive(Op::Next).await.unwrap() else {
            panic!("missing approval")
        };
        assert_eq!(
            h.drive(Op::Decide {
                ticket,
                checkout: None,
                approval: Some(super::HarnessApproval::fixture())
            })
            .await,
            Ok(Event::Ack)
        );
        assert_eq!(
            h.drive(Op::Next).await,
            Ok(Event::WorkOutputDelta {
                item_id: "i".into(),
                kind: CodexWorkKind::Command,
                delta: "work".into(),
            })
        );
        assert!(matches!(
            h.drive(Op::Next).await,
            Ok(Event::Item {
                completed: true,
                ..
            })
        ));
        assert_eq!(h.drive(Op::Interrupt).await, Ok(Event::Ack));
        assert_eq!(
            h.drive(Op::Next).await,
            Ok(Event::Completed {
                attempt: "attempt".into(),
                status: "interrupted".into(),
                failure: None,
            })
        );
        assert_eq!(h.drive(Op::Close).await, Ok(Event::Ack));
    }
}

#[tokio::test]
async fn codex_isolated_model_list_keeps_only_visible_models_and_shared_efforts() {
    let dir = tempfile::tempdir().unwrap();
    let scope = dir.path().canonicalize().unwrap();
    let exe = install(
        &scope,
        "codex",
        include_str!("../../tests/fixtures/harness-codex.py"),
    );
    let catalog = super::codex::handshake(&super::cli_resolve::fixture_launch(&exe), &scope)
        .await
        .unwrap();
    assert_eq!(catalog.models, ["codex-a", "codex-b"]);
    assert_eq!(catalog.shared_efforts, ["medium"]);
}

#[tokio::test]
async fn codex_resume_replaces_only_a_missing_rollout_and_checks_reviewer() {
    let dir = tempfile::tempdir().unwrap();
    let scope = dir.path().canonicalize().unwrap();
    let exe = install(
        &scope,
        "codex",
        include_str!("../../tests/fixtures/harness-codex.py"),
    );
    let launch = super::cli_resolve::fixture_launch(&exe);
    for (old_thread, expected) in [
        ("t", Ok(None)),
        ("gone", Ok(Some("gone".into()))),
        ("error", Err("runtime_request_rejected")),
        ("wrong-reviewer", Err("runtime_scope_mismatch")),
    ] {
        let mut driver = CodexAppServerHarness::connect(&launch, &scope, &scope)
            .await
            .unwrap();
        let result = driver
            .drive(Op::Open {
                model: None,
                resume: Some(old_thread.into()),
            })
            .await
            .map(|event| match event {
                Event::Thread {
                    id,
                    replaced_thread,
                    ..
                } => {
                    assert_eq!(id, "t");
                    replaced_thread
                }
                unexpected => panic!("unexpected observation {unexpected:?}"),
            });
        assert_eq!(result, expected);
        assert!(driver.unresolved_attempt().is_none());
        if expected.is_ok() {
            let cid = conversation(&scope);
            let transcript = || {
                super::HarnessTranscript::new(&scope, &cid, "bot", None, super::HarnessRole::Direct)
            };
            let mut runtime = identity(RuntimeKind::Codex);
            runtime.model = None;
            assert_eq!(
                driver
                    .drive(Op::Start {
                        identity: Box::new(runtime.clone()),
                        transcript: Box::new(transcript()),
                        input: if old_thread == "gone" {
                            "unauthorized-http"
                        } else {
                            "unauthorized"
                        }
                        .into(),
                    })
                    .await,
                Ok(Event::Turn("u".into()))
            );
            assert_eq!(
                driver.drive(Op::Next).await,
                Ok(Event::Completed {
                    attempt: runtime.attempt_id.clone(),
                    status: "failed".into(),
                    failure: Some(CodexTurnFailure::Unauthorized),
                })
            );
            assert!(driver.unresolved_attempt().is_none());
            assert_eq!(
                transcript().receipt(&runtime).unwrap().unwrap(),
                json!({"phase":"terminal","status":"failed","sessionId":"t"})
            );
        }
        assert_eq!(driver.drive(Op::Close).await, Ok(Event::Ack));
    }
}

#[tokio::test]
#[ignore = "requires built peer-native; set PEER_HARNESS_TEST_HELPER to its absolute path"]
async fn claude_stream_through_real_private_helper() {
    let helper =
        PathBuf::from(std::env::var_os("PEER_HARNESS_TEST_HELPER").expect("peer-native required"));
    let dir = tempfile::tempdir().unwrap();
    let scope = dir.path().canonicalize().unwrap();
    fs::write(scope.join("approved.txt"), "verified fixture").unwrap();
    let exe = install(
        &scope,
        "claude",
        include_str!("../../tests/fixtures/harness-claude.py"),
    );
    for mode in [
        "allow",
        "deny",
        "altered",
        "revoked",
        "expired",
        "cancel",
        "disconnect",
    ] {
        let mut h = ClaudeCodeHarness::connect(
            &super::cli_resolve::fixture_launch(&exe),
            &helper,
            &scope,
            &scope,
            "lease-1",
            1,
            Some(uuid::Uuid::new_v4()),
        )
        .await
        .unwrap();
        let cid = conversation(&scope);
        let transcript =
            super::HarnessTranscript::new(&scope, &cid, "bot", None, super::HarnessRole::Direct);
        let token = crate::CancellationToken::new();
        if mode == "cancel" {
            let t = token.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                t.cancel();
            });
        }
        let mut grants = 0;
        let scope_args = json!({"file_path":scope.join("approved.txt")});
        let digest = format!(
            "{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(
                peer_protocol::javascript_json_string(&scope_args)
                    .unwrap()
                    .as_bytes()
            )
        );
        let result = h
            .drive(ClaudeTurn {
                identity: identity(RuntimeKind::ClaudeCode),
                prompt: mode,
                transcript: &transcript,
                cancel: &token,
                authorize: &mut |f, lease, id, tool, args| {
                    assert_eq!(
                        (&*f.run_id, &*f.attempt_id, lease, id, tool, args),
                        (
                            "run",
                            "attempt",
                            "lease-1",
                            "read1",
                            "Read",
                            digest.as_str()
                        )
                    );
                    grants += 1;
                    (mode == "allow").then(super::HarnessApproval::fixture)
                },
                output: &mut |_| Ok(()),
            })
            .await;
        if matches!(mode, "cancel" | "disconnect") {
            assert_eq!(result.unwrap_err(), "runtime_attempt_effect_unknown");
            assert_eq!(h.unresolved_attempt().unwrap().attempt_id, "attempt");
        } else {
            assert_eq!(
                result.unwrap()["result"],
                if mode == "allow" {
                    "verified fixture"
                } else {
                    "denied"
                }
            );
            assert_eq!(grants, usize::from(!matches!(mode, "altered" | "expired")));
            h.stop().await.unwrap();
        }
    }
}

#[tokio::test]
async fn managed_file_callbacks_revalidate_worker_claim_and_physical_diff() {
    use peer_protocol::{ConversationExecutionIdentity, ExecutionResourceOwner};
    use peer_store::{ExecutionResourceStore, ResourceAcquire};
    let sandbox = tempfile::tempdir().unwrap();
    let home = sandbox.path().canonicalize().unwrap();
    let main = home.join("primary");
    fs::create_dir(&main).unwrap();
    let git = |at: &Path, args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(at)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "user.name=Fixture",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        String::from_utf8(output.stdout).unwrap()
    };
    git(&main, &["init", "-b", "main"]);
    fs::write(main.join("artifact.txt"), "base\n").unwrap();
    git(&main, &["add", "artifact.txt"]);
    git(&main, &["commit", "-m", "base"]);
    let baseline = git(&main, &["rev-parse", "HEAD"]);
    let tree = home.join("goal-plans/worktrees/run/run");
    fs::create_dir_all(tree.parent().unwrap()).unwrap();
    git(
        &main,
        &[
            "worktree",
            "add",
            "--detach",
            tree.to_str().unwrap(),
            baseline.trim(),
        ],
    );
    let exe = install(
        &home,
        "codex",
        include_str!("../../tests/fixtures/harness-codex.py"),
    );
    let mut store = ExecutionResourceStore::open_or_initialize(&home).unwrap();
    let mut frozen = identity(RuntimeKind::Codex);
    let (dev, ino) = peer_store::path_dev_ino(&tree).unwrap();
    frozen.worktree_id = Some(format!("{dev:x}-{ino:x}"));
    let at = "2026-12-05T00:00:00Z";
    for mode in [
        "managed-unclaimed",
        "managed-escape",
        "managed-revoked",
        "managed-allow",
    ] {
        frozen.attempt_id = uuid::Uuid::new_v4().to_string();
        let cid = conversation(&home);
        let owner = ExecutionResourceOwner::NativeWorker {
            workspace_id: "bot".into(),
            execution: ConversationExecutionIdentity {
                conversation_id: cid.clone(),
                stream_id: frozen.attempt_id.clone(),
            },
            tool_call_id: None,
            host_epoch: "lease".into(),
        };
        let ResourceAcquire::Acquired(claim) = store
            .acquire_owned(
                owner,
                &[peer_store::checkout_write_scope(&tree).unwrap()],
                None,
                at,
            )
            .unwrap()
        else {
            panic!("checkout unavailable")
        };
        let checkout =
            super::WorkerCheckout::bind(&home, &tree, &main, &frozen, claim.clone(), "lease")
                .unwrap();
        assert!(
            super::WorkerCheckout::bind(&home, &main, &main, &frozen, claim.clone(), "lease")
                .is_err()
        );
        let mut driver =
            CodexAppServerHarness::connect(&super::cli_resolve::fixture_launch(&exe), &tree, &home)
                .await
                .unwrap();
        driver
            .drive(Op::Open {
                model: Some("fixture".into()),
                resume: None,
            })
            .await
            .unwrap();
        driver
            .drive(Op::Start {
                identity: Box::new(frozen.clone()),
                input: mode.into(),
                transcript: Box::new(super::HarnessTranscript::new(
                    &home,
                    &cid,
                    "bot",
                    None,
                    super::HarnessRole::Worker,
                )),
            })
            .await
            .unwrap();
        assert!(matches!(
            driver.drive(Op::Next).await.unwrap(),
            Event::Item {
                completed: false,
                ..
            }
        ));
        let Event::Approval { ticket, .. } = driver.drive(Op::Next).await.unwrap() else {
            panic!("approval required")
        };
        if mode == "managed-revoked" {
            store.finish_owned(&claim, at).unwrap();
        }
        driver
            .drive(Op::Decide {
                ticket,
                approval: Some(super::HarnessApproval::fixture()),
                checkout: (mode != "managed-unclaimed").then(|| Box::new(checkout)),
            })
            .await
            .unwrap();
        assert!(matches!(
            driver.drive(Op::Next).await.unwrap(),
            Event::Item {
                completed: true,
                ..
            }
        ));
        assert!(matches!(
            driver.drive(Op::Next).await.unwrap(),
            Event::Completed { .. }
        ));
        driver.drive(Op::Close).await.unwrap();
        if mode != "managed-revoked" {
            store.finish_owned(&claim, at).unwrap();
        }
        let diff = git(
            &tree,
            &["diff", "--no-ext-diff", "HEAD", "--", "artifact.txt"],
        );
        assert_eq!(
            diff.contains("+reviewed candidate"),
            mode == "managed-allow"
        );
        assert_eq!(git(&main, &["status", "--porcelain"]), "");
        assert_eq!(git(&main, &["rev-parse", "HEAD"]), baseline);
        assert!(!tree.parent().unwrap().join("escape.txt").exists());
    }
}

#[tokio::test]
async fn codex_probe_allows_cold_start_but_bounds_a_stalled_fixture() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let slow = install(
        &home,
        "codex-slow",
        r#"#!/bin/sh
sleep 0.65
if [ "$2" = "--stdio" ]; then
    read -r message
    printf '%s\n' '{"id":1,"result":{"userAgent":"fixture/slow"}}'
    read -r message
else
    mkdir -p schema/v2
    printf '%s\n' '{"properties":{"model":{},"sandbox":{},"approvalPolicy":{},"approvalsReviewer":{},"cwd":{}}}' > schema/v2/ThreadStartParams.json
    printf '%s\n' '{"properties":{"threadId":{},"input":{},"model":{},"effort":{}}}' > schema/v2/TurnStartParams.json
fi
"#,
    );
    let slow = super::cli_resolve::fixture_launch(&slow);
    let (handshake, schema) = tokio::join!(
        super::codex::handshake(&slow, &home),
        super::codex::schema(&slow, &home)
    );
    handshake.unwrap();
    assert!(schema.unwrap().supports_direct_chat);

    let stalled_home = home.join("stalled");
    fs::create_dir(&stalled_home).unwrap();
    let stalled = install(&home, "codex-stalled", "#!/bin/sh\nexec sleep 30\n");
    let stalled = super::cli_resolve::fixture_launch(&stalled);
    let (handshake, schema) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(
            super::codex::handshake(&stalled, &stalled_home),
            super::codex::schema(&stalled, &stalled_home)
        )
    })
    .await
    .expect("both probe attempts must stop inside their hard deadlines");
    assert_eq!(handshake.unwrap_err(), "runtime_probe_timeout");
    assert_eq!(schema.unwrap_err(), "runtime_probe_timeout");
}
