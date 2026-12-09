use super::*;
use super::{
    AcpCatalog, AcpCatalogProbe, CATALOG_PROBE_BUDGET, GenericAcpClientDriver, INITIALIZE_BUDGET,
};
use crate::harness::{HarnessRole, cli_resolve::fixture_launch};
use crate::manifest::{FrozenRuntimeInstance, ManifestCatalog, preset};
use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeKind};
use peer_store::{ConversationStore, NewConversation};
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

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
        assert_eq!(driver.agent_version().as_deref(), Some("2.4.5"));
        driver.open(None, None, None).await.unwrap();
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
        driver.open(session.as_deref(), None, None).await.unwrap();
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

fn config_log(root: &Path) -> String {
    fs::read_to_string(root.join("acp-config-log")).unwrap_or_default()
}

fn opened(probe: AcpCatalogProbe) -> AcpCatalog {
    match probe {
        AcpCatalogProbe::Ready(catalog) => catalog,
        AcpCatalogProbe::AuthRequired => panic!("authentication required"),
        AcpCatalogProbe::Failed(code) => panic!("catalog probe failed: {code}"),
    }
}

#[tokio::test]
async fn catalog_reads_thought_level_and_refreshes_the_preferred_model() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut driver = connect_protocol(&root, "acp-catalog").await;
    let catalog = opened(driver.probe_catalog(None).await);
    assert_eq!(catalog.models, ["model-a", "model-b", "model-c"]);
    assert_eq!(
        catalog
            .routing_models
            .iter()
            .find(|model| model.id == "model-a")
            .unwrap()
            .label,
        "Model A"
    );
    assert_eq!(
        catalog.efforts,
        ["none", "minimal", "low", "high", "max", "ultra"]
    );
    assert_eq!(catalog.default_effort.as_deref(), Some("high"));
    assert!(catalog.routing_models.iter().all(|model| {
        model.reasoning_effort_levels == catalog.efforts
            && model.default_reasoning_effort.as_deref() == Some("high")
            && !model
                .reasoning_effort_levels
                .iter()
                .any(|effort| effort == "decoy")
    }));
    driver.stop().await.unwrap();

    let mut driver = connect_protocol(&root, "acp-catalog").await;
    let refreshed = opened(driver.probe_catalog(Some("model-b")).await);
    assert_eq!(refreshed.efforts, ["ultra", "extended"]);
    assert_eq!(refreshed.default_effort.as_deref(), Some("ultra"));
    assert_eq!(
        refreshed
            .routing_models
            .iter()
            .find(|model| model.id == "model-b")
            .unwrap()
            .reasoning_effort_levels,
        refreshed.efforts
    );
    assert_eq!(config_log(&root), "model=model-b\n");
    driver.stop().await.unwrap();
}

#[tokio::test]
async fn catalog_reads_reasoning_effort_id_variant() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut driver = connect_protocol(&root, "acp-effort-id").await;
    let catalog = opened(driver.probe_catalog(None).await);
    assert!(catalog.models.is_empty());
    assert_eq!(catalog.efforts, ["low", "xhigh", "extended"]);
    assert_eq!(catalog.default_effort, None);
    driver.stop().await.unwrap();
}

#[tokio::test]
async fn missing_effort_option_stays_empty_and_rejects_a_forced_effort() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut driver = connect(&root).await;
    let catalog = opened(driver.probe_catalog(None).await);
    assert!(catalog.efforts.is_empty());
    assert_eq!(catalog.default_effort, None);
    assert!(catalog.routing_models.iter().all(|model| {
        model.reasoning_effort_levels.is_empty() && model.default_reasoning_effort.is_none()
    }));
    assert_eq!(
        driver.open(None, None, Some("ultra")).await.unwrap_err(),
        "runtime_effort_unavailable"
    );
    driver.stop().await.unwrap();
}

#[tokio::test]
async fn open_switches_model_then_effort_and_reuses_cached_options() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut driver = connect_protocol(&root, "acp-effort").await;
    let opened = driver
        .open(None, Some("model-b"), Some("ultra"))
        .await
        .unwrap();
    assert_eq!(opened.model.as_deref(), Some("model-b"));
    assert_eq!(opened.effort.as_deref(), Some("ultra"));
    let session = driver.session_id().unwrap().to_owned();
    let reopened = driver
        .open(Some(&session), None, Some("high"))
        .await
        .unwrap();
    assert_eq!(reopened.model.as_deref(), Some("model-b"));
    assert_eq!(reopened.effort.as_deref(), Some("high"));
    let bare = driver
        .open(Some(&session), None, Some("max"))
        .await
        .unwrap();
    assert_eq!(bare.effort.as_deref(), Some("max"));
    assert_eq!(
        driver
            .open(Some(&session), None, Some("extended"))
            .await
            .unwrap_err(),
        "runtime_effort_unavailable"
    );
    assert_eq!(
        config_log(&root),
        "model=model-b\nthought_level=ultra\nthought_level=high\nthought_level=max\n"
    );
    driver.stop().await.unwrap();
}

#[tokio::test]
async fn hot_session_switches_model_from_cached_options() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut driver = connect_protocol(&root, "acp-effort").await;
    let opened = driver
        .open(None, Some("model-b"), Some("ultra"))
        .await
        .unwrap();
    let session = driver.session_id().unwrap().to_owned();
    assert_eq!(opened.model.as_deref(), Some("model-b"));
    let switched = driver
        .open(Some(&session), Some("model-a"), Some("minimal"))
        .await
        .unwrap();
    assert_eq!(switched.model.as_deref(), Some("model-a"));
    assert_eq!(switched.effort.as_deref(), Some("minimal"));
    assert_eq!(
        config_log(&root),
        "model=model-b\nthought_level=ultra\nmodel=model-a\nthought_level=minimal\n"
    );
    driver.stop().await.unwrap();
}

#[tokio::test]
async fn lease_acquire_accepts_a_factory_effort() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let binary = root.join("acp-fixture");
    fs::write(
        &binary,
        include_bytes!("../../tests/fixtures/harness-acp.py"),
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let manifest = ManifestCatalog::get("opencode").unwrap();
    let mut instance = preset(manifest);
    instance.settings.binary_path = Some(binary.to_string_lossy().into_owned());
    let frozen = FrozenRuntimeInstance {
        revision: 1,
        instance,
    };
    let binding = RuntimeBinding {
        kind: RuntimeKind::Acp,
        acp_product_id: Some("opencode".into()),
        effort: Some("ultra".into()),
        ..RuntimeBinding::default()
    };
    assert!(binding.validate().is_ok());
    let lease = AcpLease::acquire(&root, &root, &frozen, &binding)
        .await
        .expect("OpenCode 2.4.5 meets the verified floor");
    lease.finish(false).await.unwrap();
}

#[test]
fn catalog_probe_budget_covers_slow_agents() {
    assert!(CATALOG_PROBE_BUDGET >= Duration::from_secs(15));
    assert!(INITIALIZE_BUDGET >= Duration::from_secs(8));
}

#[tokio::test]
async fn catalog_authentication_required_is_not_an_empty_list() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut driver = connect_protocol(&root, "acp-auth").await;
    let probe = driver.probe_catalog(None).await;
    assert!(matches!(probe, AcpCatalogProbe::AuthRequired));
    driver.stop().await.unwrap();
}

#[tokio::test]
async fn catalog_v2_available_models_fill_the_list_without_config_options() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut driver = connect_protocol(&root, "acp-v2-models").await;
    let catalog = opened(driver.probe_catalog(None).await);
    assert_eq!(
        catalog.models,
        [
            "grok-4.7[context=256k,reasoning_effort=high,fast=true]",
            "composer-2.5[fast=true]",
        ]
    );
    assert_eq!(
        catalog
            .routing_models
            .iter()
            .map(|model| model.label.as_str())
            .collect::<Vec<_>>(),
        ["Grok 4.7", "Composer 2.5"]
    );
    driver.stop().await.unwrap();
}

#[tokio::test]
async fn catalog_probe_timeout_is_a_failed_probe() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut driver = connect_protocol(&root, "acp-hang").await;
    let probe = driver
        .probe_catalog_within(None, Duration::from_millis(200))
        .await;
    assert!(matches!(
        probe,
        AcpCatalogProbe::Failed("runtime_catalog_probe_timeout")
    ));
    driver.stop().await.unwrap();
}

#[tokio::test]
async fn catalog_close_does_not_wait_out_a_silent_agent() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut driver = connect_protocol(&root, "acp-close-hang").await;
    let started = std::time::Instant::now();
    let catalog = opened(driver.probe_catalog(None).await);
    assert!(catalog.models.is_empty());
    assert!(started.elapsed() < Duration::from_secs(3));
    driver.stop().await.unwrap();
}
