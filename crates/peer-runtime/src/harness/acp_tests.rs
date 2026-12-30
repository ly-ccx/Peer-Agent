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
        control_fingerprint: None,
        fast_mode: None,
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
async fn omp_stdio_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let binary = root.join("omp");
    fs::write(
        &binary,
        include_bytes!("../../tests/fixtures/harness-acp.py"),
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let m = ManifestCatalog::get("omp").unwrap();
    let mut driver = GenericAcpClientDriver::connect(
        m,
        &fixture_launch(&binary),
        &[&m.discovery.default_acp_args[0]],
        &root,
        true,
    )
    .await
    .unwrap();
    let conv = conversation(&root);
    let mut id = identity("omp-test");
    id.runtime_instance_id = "omp-default".into();
    id.manifest_id = Some("omp".into());
    driver.open(None, None, None).await.unwrap();
    driver
        .start(
            id,
            HarnessTranscript::new(&root, &conv, "bot", None, HarnessRole::Direct),
            "deny",
            &[],
        )
        .await
        .unwrap();
    let mut replied = false;
    loop {
        match driver.next().await.unwrap() {
            AcpEvent::Permission(_) => driver.resolve_permission(false, false).await.unwrap(),
            AcpEvent::Text(s) => replied |= s == "Fixture reply",
            AcpEvent::Completed { reason } => {
                assert_eq!(reason, "end_turn");
                break;
            }
            _ => {}
        }
    }
    driver.stop().await.unwrap();
    assert!(replied && !root.join("fixture-effect.txt").exists());
}

#[tokio::test]
async fn acp_prompt_budget_uses_encoded_bytes_before_opening_a_turn() {
    for arg in ["acp", "acp-v2"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut driver = connect_protocol(&root, arg).await;
        let conversation = conversation(&root);
        let transcript =
            || HarnessTranscript::new(&root, &conversation, "bot", None, HarnessRole::Direct);
        driver.open(None, None, None).await.unwrap();
        let previous = driver.sequence;
        let oversized = identity("oversized");
        let controls = "\x01".repeat(200_000);
        assert_eq!(
            driver
                .start(oversized.clone(), transcript(), &controls, &[])
                .await,
            Err("runtime_prompt_too_large")
        );
        assert!(driver.turn.is_none() && driver.pending.is_none());
        assert_eq!(driver.sequence, previous);
        assert!(transcript().receipt(&oversized).unwrap().is_none());
        let prompt = format!("{}ok", "核".repeat(66_666));
        assert_eq!(prompt.len(), 200_000);
        driver
            .start(identity("accepted"), transcript(), &prompt, &[])
            .await
            .unwrap();
        assert!(matches!(driver.next().await.unwrap(), AcpEvent::Thought(_)));
        driver.stop().await.unwrap();
    }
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
            .start(identity("first"), transcript(), input, &[])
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
        if wire == 2 {
            let u = driver.observed_usage().unwrap();
            assert_eq!(
                (
                    u.input_tokens,
                    u.output_tokens,
                    u.cache_read_tokens,
                    u.cache_write_tokens
                ),
                (20, 5, 13, 2)
            );
            assert_eq!(driver.usage_fields()["thoughtTokens"], 3);
            assert!(driver.usage_fields()["providerRequestCount"].is_null());
        }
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
            .start(identity(mode), transcript(), mode, &[])
            .await
            .unwrap();
        if mode == "disconnect" {
            // This fixture calls os._exit(0). The guardian confirms a real
            // process exit even when descendants retain the stdout pipe.
            assert_eq!(driver.next().await.unwrap_err(), "runtime_process_exited");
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

#[tokio::test]
async fn acp_multimodal_prompt_sends_image_blocks_supports_image_only_large_frames_and_rejects_unsupported()
 {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let capture = root.join("captured-prompts.jsonl");
    let script = root.join("acp-image-mock");
    fs::write(
        &script,
        format!(
            r#"#!/usr/bin/env python3
import json, sys

image_cap = sys.argv[1] == "image-ok"
capture_path = {capture:?}

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        resp = {{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{
                "protocolVersion": 1,
                "agentInfo": {{"name": "mock-acp", "version": "1.0.0"}},
                "agentCapabilities": {{
                    "loadSession": True,
                    "promptCapabilities": {{"image": image_cap, "audio": False, "embeddedContext": False}},
                }},
            }},
        }}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "session/new":
        resp = {{"jsonrpc": "2.0", "id": mid, "result": {{"sessionId": "sess-img"}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "session/prompt":
        with open(capture_path, "a") as f:
            f.write(json.dumps(msg["params"]) + "\n")
        sys.stdout.write(json.dumps({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": "sess-img",
                "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": "ok"}}}},
            }},
        }}) + "\n")
        sys.stdout.write(json.dumps({{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{"stopReason": "end_turn"}},
        }}) + "\n")
        sys.stdout.flush()
"#,
            capture = capture.to_string_lossy()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();

    let manifest = crate::manifest::ManifestCatalog::get("opencode").unwrap();
    let cid = conversation(&root);
    let transcript = || HarnessTranscript::new(&root, &cid, "bot", None, HarnessRole::Direct);

    // 1. Engine with image=true: >1 MiB image+text AND image-only turn.
    let mut driver = GenericAcpClientDriver::connect(
        manifest,
        &fixture_launch(&script),
        &["image-ok"],
        &root,
        true,
    )
    .await
    .unwrap();
    assert_eq!(
        driver.capabilities(manifest, true).supports_image_input,
        Some(true)
    );
    driver.open(None, None, None).await.unwrap();

    let mut large_png = b"\x89PNG\r\n\x1a\n".to_vec();
    large_png.resize(1_200_000, 0x5Au8); // >1 MiB raw (>1.6 MiB base64 JSON frame)
    let large_img = crate::harness::ExternalImageAttachment {
        mime_type: "image/png".into(),
        bytes: large_png,
        name: Some("big.png".into()),
    };
    driver
        .start(
            identity("img-text"),
            transcript(),
            "inspect this",
            std::slice::from_ref(&large_img),
        )
        .await
        .unwrap();
    while !matches!(driver.next().await.unwrap(), AcpEvent::Completed { .. }) {}

    let small_img = crate::harness::ExternalImageAttachment {
        mime_type: "image/png".into(),
        bytes: b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec(),
        name: Some("only.png".into()),
    };
    driver
        .start(
            identity("img-only"),
            transcript(),
            "   ",
            std::slice::from_ref(&small_img),
        )
        .await
        .unwrap();
    while !matches!(driver.next().await.unwrap(), AcpEvent::Completed { .. }) {}

    // 2. Oversize frame (>24 MiB encoded) is rejected cleanly.
    let mut huge_png = b"\x89PNG\r\n\x1a\n".to_vec();
    huge_png.resize(19 * 1024 * 1024, 0x11u8); // ~25.3 MiB base64 > 24 MiB frame cap
    let huge_img = crate::harness::ExternalImageAttachment {
        mime_type: "image/png".into(),
        bytes: huge_png,
        name: Some("huge.png".into()),
    };
    let err = driver
        .start(identity("img-huge"), transcript(), "too big", &[huge_img])
        .await
        .unwrap_err();
    assert_eq!(err, "CONVERSATION_ATTACHMENT_TOO_LARGE");
    driver.stop().await.unwrap();

    let lines: Vec<serde_json::Value> = fs::read_to_string(&capture)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    // Turn 1: image + text
    let p1 = lines[0]["prompt"].as_array().unwrap();
    assert_eq!(p1.len(), 2);
    assert_eq!(p1[0]["type"], "image");
    assert_eq!(p1[0]["mimeType"], "image/png");
    assert_eq!(p1[0]["data"], large_img.base64());
    assert!(!p1[0]["data"].as_str().unwrap().starts_with("data:"));
    assert_eq!(
        p1[1],
        serde_json::json!({"type": "text", "text": "inspect this"})
    );
    // Turn 2: image-only (no empty text block)
    let p2 = lines[1]["prompt"].as_array().unwrap();
    assert_eq!(p2.len(), 1);
    assert_eq!(p2[0]["type"], "image");
    assert_eq!(p2[0]["data"], small_img.base64());

    // 3. Engine declaring promptCapabilities.image=false rejects images cleanly.
    let mut no_img_driver = GenericAcpClientDriver::connect(
        manifest,
        &fixture_launch(&script),
        &["image-no"],
        &root,
        true,
    )
    .await
    .unwrap();
    assert_eq!(
        no_img_driver
            .capabilities(manifest, true)
            .supports_image_input,
        Some(false)
    );
    no_img_driver.open(None, None, None).await.unwrap();
    let err = no_img_driver
        .start(identity("img-denied"), transcript(), "?", &[small_img])
        .await
        .unwrap_err();
    assert_eq!(err, "CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED");
    no_img_driver.stop().await.unwrap();
}

#[tokio::test]
async fn acp_session_load_request_failed_falls_back_to_new_session_while_auth_fails() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let script = root.join("acp-resume-fallback");
    fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    msg = json.loads(raw)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        sys.stdout.write(json.dumps({
            "jsonrpc": "2.0", "id": mid,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {"loadSession": True}
            }
        }) + "\n")
    elif method == "session/load":
        sid = msg["params"]["sessionId"]
        if sid == "auth-fail":
            sys.stdout.write(json.dumps({
                "jsonrpc": "2.0", "id": mid,
                "error": {"code": -32000, "message": "Authentication required"}
            }) + "\n")
        else:
            sys.stdout.write(json.dumps({
                "jsonrpc": "2.0", "id": mid,
                "error": {"code": -32002 if sid == "missing" else -32602, "message": "Session expired on backend"}
            }) + "\n")
    elif method == "session/new":
        sys.stdout.write(json.dumps({
            "jsonrpc": "2.0", "id": mid,
            "result": {"sessionId": "fresh-session-1"}
        }) + "\n")
    sys.stdout.flush()
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let manifest = crate::manifest::ManifestCatalog::get("antigravity_acp").unwrap();
    let mut driver =
        GenericAcpClientDriver::connect(manifest, &fixture_launch(&script), &[], &root, true)
            .await
            .unwrap();
    let opened = driver
        .open(Some("expired-session"), None, None)
        .await
        .unwrap();
    assert_eq!(opened.resume_diagnostic, Some("runtime_acp_request_failed"));
    assert_eq!(driver.session.as_deref(), Some("fresh-session-1"));
    driver.stop().await.unwrap();

    let mut missing =
        GenericAcpClientDriver::connect(manifest, &fixture_launch(&script), &[], &root, true)
            .await
            .unwrap();
    assert_eq!(
        missing
            .open(Some("missing"), None, None)
            .await
            .unwrap()
            .resume_diagnostic,
        Some("runtime_acp_session_missing")
    );
    missing.stop().await.unwrap();

    let mut auth_driver =
        GenericAcpClientDriver::connect(manifest, &fixture_launch(&script), &[], &root, true)
            .await
            .unwrap();
    let err = auth_driver
        .open(Some("auth-fail"), None, None)
        .await
        .unwrap_err();
    assert_eq!(err, "runtime_acp_auth_required");
    auth_driver.stop().await.unwrap();
}

#[tokio::test]
async fn cold_load_uses_session_budget_and_only_response_timeout_allows_replacement() {
    assert_eq!(SESSION_BUDGET.as_millis(), 15_000);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("exercise-recovery"), "slow").unwrap();
    let mut driver = connect(root).await;
    driver.session_budget = Duration::from_millis(300);
    driver.open(Some("ses-fixture"), None, None).await.unwrap();
    driver.stop().await.unwrap();
    assert!(
        !fs::read_to_string(root.join("recovery.log"))
            .unwrap()
            .contains("session/new")
    );
    fs::write(root.join("exercise-recovery"), "double").unwrap();
    for (session, method) in [(Some("ses-fixture"), "session/load"), (None, "session/new")] {
        let mut driver = connect(root).await;
        driver.session_budget = Duration::from_millis(70);
        assert_eq!(
            driver.open(session, None, None).await.unwrap_err(),
            "runtime_protocol_timeout"
        );
        let error = driver.timeout().unwrap();
        assert_eq!(error.method, method);
        assert_eq!(error.budget_ms, 70);
        assert!(error.elapsed_ms >= 70);
        assert_eq!(error.is_resume_response(), session.is_some());
        for (method, phase) in [
            ("initialize", "response"),
            ("session/prompt", "write"),
            ("session/load", "write"),
        ] {
            assert!(
                !AcpTimeout {
                    method,
                    phase,
                    ..error
                }
                .is_resume_response()
            );
        }
        driver.stop().await.unwrap();
    }
}

#[tokio::test]
async fn opaque_model_ids_are_sent_unchanged_only_on_switch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("exercise-recovery"), "models").unwrap();
    let mut driver = connect(root).await;
    driver.open(None, Some("default[]"), None).await.unwrap();
    assert!(!root.join("model-wire").exists());
    let variant = "variant[context=256k,reasoning_effort=high,fast=true]";
    for model in [variant, "default[]", "default[]"] {
        driver
            .open(Some("ses-fixture"), Some(model), None)
            .await
            .unwrap();
    }
    assert_eq!(
        fs::read_to_string(root.join("model-wire")).unwrap(),
        format!("{variant}\ndefault[]\n")
    );
    driver.stop().await.unwrap();
}

#[tokio::test]
async fn fast_mode_negotiates_live_speed_only_when_declared() {
    for (name, capable) in [("acp-speed", true), ("acp-effort", false)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut driver = connect_protocol(&root, name).await;
        let catalog = opened(driver.probe_catalog(None).await);
        assert!(!catalog.routing_models.is_empty());
        assert!(
            catalog
                .routing_models
                .iter()
                .all(|m| m.supports_fast_mode == capable)
        );
        driver.fast_mode = true;
        driver.open(None, None, None).await.unwrap();
        let session = driver.session_id().unwrap().to_owned();
        driver.fast_mode = false;
        driver.open(Some(&session), None, None).await.unwrap();
        driver.stop().await.unwrap();
        assert_eq!(
            config_log(&root),
            if capable {
                "latency=fast\nlatency=standard\n"
            } else {
                ""
            }
        );
    }
}
