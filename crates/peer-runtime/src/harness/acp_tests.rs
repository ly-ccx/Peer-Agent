use super::*;
use crate::harness::{HarnessRole, cli_resolve::fixture_launch};
use peer_protocol::runtime_harness::RuntimeKind;
use peer_store::{ConversationStore, NewConversation};
use std::{fs, os::unix::fs::PermissionsExt};

pub(in crate::harness) async fn connect(dir: &Path) -> GenericAcpClientDriver {
    connect_protocol(dir, "acp").await
}

async fn connect_protocol(dir: &Path, arg: &str) -> GenericAcpClientDriver {
    let binary = dir.join("acp-fixture");
    fs::write(
        &binary,
        include_bytes!("../../tests/fixtures/harness-acp.py"),
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    GenericAcpClientDriver::connect(
        crate::manifest::ManifestCatalog::get("opencode").unwrap(),
        &fixture_launch(&binary),
        &[arg],
        dir,
        true,
    )
    .await
    .unwrap()
}

fn conversation(home: &Path) -> String {
    ConversationStore::new(home)
        .create_with_model(
            &NewConversation {
                title: "Fixture",
                workspace_path: None,
                mode: "chat",
                created_at: "2026-12-06T00:00:00Z",
            },
            None,
            None,
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}

fn identity(attempt: &str) -> RuntimeFrozenIdentity {
    RuntimeFrozenIdentity {
        run_runtime_kind: RuntimeKind::Acp,
        runtime_instance_id: "opencode-default".into(),
        manifest_id: None,
        instance_config_fingerprint: None,
        model_provider_id: None,
        model: None,
        effort: None,
        profile_revision: None,
        account_scope: None,
        account_usage_revision: None,
        worktree_id: None,
        run_id: attempt.into(),
        turn_id: attempt.into(),
        attempt_id: attempt.into(),
    }
}

async fn assert_reaped(pid: u32, child: u32) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !crate::recorder::group_absent(pid)
            || rustix::process::Pid::from_raw(child as i32)
                .is_some_and(|pid| rustix::process::test_kill_process(pid).is_ok())
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("process tree must be gone");
}

#[tokio::test]
async fn duplex_approval_and_isolated_denial() {
    for (arg, wire, input, allowed) in [
        ("acp", 1, "deny", false),
        ("acp", 1, "allow", true),
        ("acp-v2", 2, "deny", false),
        ("acp-v2", 2, "allow", true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut driver = connect_protocol(&root, arg).await;
        let conversation = conversation(&root);
        let transcript =
            || HarnessTranscript::new(&root, &conversation, "bot", None, HarnessRole::Direct);
        assert_eq!(driver.wire_version, wire);
        assert!(driver.agent_matches_version("2.4.5"));
        driver.open(None, None).await.unwrap();
        driver
            .start(identity("first"), transcript(), input)
            .await
            .unwrap();
        assert!(
            matches!(driver.next().await.unwrap(), AcpEvent::Thought(text) if text == "Thought")
        );
        assert!(matches!(
            driver.next().await.unwrap(),
            AcpEvent::Usage { used: 5, size: 200 }
        ));
        assert!(matches!(
            driver.next().await.unwrap(),
            AcpEvent::Tool { .. }
        ));
        assert!(matches!(
            driver.next().await.unwrap(),
            AcpEvent::Permission(_)
        ));
        driver.resolve_permission(allowed, false).await.unwrap();
        assert!(matches!(
            driver.next().await.unwrap(),
            AcpEvent::Tool { .. }
        ));
        assert!(
            matches!(driver.next().await.unwrap(), AcpEvent::Text(text) if text == "Fixture reply")
        );
        assert!(
            matches!(driver.next().await.unwrap(), AcpEvent::Completed { reason } if reason == "end_turn")
        );
        assert_eq!(root.join("fixture-effect.txt").exists(), allowed);
        assert_eq!(
            transcript().receipt(&identity("first")).unwrap().unwrap()["status"],
            "completed"
        );
        let pid = driver.pid();
        let child = fs::read_to_string(root.join("acp-descendant"))
            .unwrap()
            .parse()
            .unwrap();
        driver.stop().await.unwrap();
        assert_reaped(pid, child).await;
    }
}

#[tokio::test]
async fn stop_and_timeout_contain_tree_and_cold_load_ignores_replay() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let conversation = conversation(&root);
    let transcript =
        || HarnessTranscript::new(&root, &conversation, "bot", None, HarnessRole::Direct);
    let mut session = None;
    for mode in ["stop", "ignore_stop", "disconnect"] {
        let mut driver = connect(&root).await;
        driver.open(session.as_deref(), None).await.unwrap();
        driver
            .start(identity(mode), transcript(), mode)
            .await
            .unwrap();
        if mode == "disconnect" {
            assert_eq!(driver.next().await.unwrap_err(), "runtime_disconnected");
        } else {
            assert!(
                matches!(driver.next().await.unwrap(), AcpEvent::Text(text) if text == "Working")
            );
            driver.cancel().await.unwrap();
            assert!(root.join("acp-cancelled").exists());
        }
        let receipt = transcript().receipt(&identity(mode)).unwrap().unwrap();
        session = Some(receipt["sessionId"].as_str().unwrap().to_owned());
        let pid = driver.pid();
        let child = fs::read_to_string(root.join("acp-descendant"))
            .unwrap()
            .parse()
            .unwrap();
        driver.stop().await.unwrap();
        assert_reaped(pid, child).await;
    }
    assert!(root.join("acp-resumed").exists());
}
