use super::{
    ClaudeCodeHarness, ClaudeTurn, CodexAppServerHarness, CodexObservation as Event,
    CodexOperation as Op, HarnessRuntime,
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
        let mut h = CodexAppServerHarness::connect(&exe, &scope, &scope)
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
                input: mode.into(),
            })
            .await;
        if mode == "disconnect" {
            assert_eq!(start, Err("runtime_attempt_effect_unknown"));
            assert_eq!(h.unresolved_attempt().unwrap().attempt_id, "attempt");
            assert_eq!(h.drive(Op::Next).await, Err("runtime_session_closed"));
            continue;
        }
        assert_eq!(start, Ok(Event::Turn("u".into())));
        assert_eq!(h.drive(Op::Steer("update".into())).await, Ok(Event::Ack));
        assert_eq!(
            h.drive(Op::Next).await,
            Ok(Event::Delta("candidate".into()))
        );
        assert!(matches!(h.drive(Op::Next).await, Ok(Event::Usage(_))));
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
                allow_once: true
            })
            .await,
            Ok(Event::Ack)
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
                status: "interrupted".into()
            })
        );
        assert_eq!(h.drive(Op::Close).await, Ok(Event::Ack));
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
        "cancel",
        "disconnect",
    ] {
        let mut h = ClaudeCodeHarness::connect(
            &exe,
            &helper,
            &scope,
            &scope,
            "lease-1",
            1,
            Some(uuid::Uuid::new_v4()),
        )
        .await
        .unwrap();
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
                    mode == "allow"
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
            assert_eq!(grants, usize::from(mode != "altered"));
            h.stop().await.unwrap();
        }
    }
}
