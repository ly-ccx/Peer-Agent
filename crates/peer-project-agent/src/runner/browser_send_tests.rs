use super::*;
use crate::test_model::{HttpScriptHandler, start_http_mock_server};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use peer_runtime::model::{
    BrowserHistory, ModelConfig,
    wire::{GenerationOptions, Wire},
};
use peer_store::{
    PolicyStore, ToolArtifactStore,
    browser_image::{ImageCapture, SensitivityClass},
    vault_rules::browser::{ImageGrantBinding, destination},
};

#[tokio::test]
#[ignore = "requires an installed Chromium executable"]
async fn browser_private_arguments_stay_out_of_activity_trace_and_checkpoint() {
    use crate::test_model::{mock_model, sse_tool_call, start_mock_server};
    use peer_runtime::session_host::LocalPermissionDecision as Decision;
    const CANARY: &str = "synthetic-private-browser-argument-7802";
    struct Port(Decision);
    impl PermissionInput for Port {
        fn decide<'a>(
            &'a mut self,
            prompt: Value,
            _: &'a CancellationToken,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Decision> + 'a>> {
            assert!(!prompt.to_string().contains(CANARY));
            Box::pin(async move { self.0 })
        }
    }
    for (decision, expected) in [
        (Decision::Deny, "denied"),
        (Decision::Cancel, "cancelled"),
        (Decision::Approve, "success"),
    ] {
        let home = tempfile::tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let checkout = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, _) = host
            .bind_workspace(checkout.path(), Some("Browser privacy"))
            .unwrap();
        host.runner()
            .set_direct_permission_factory(Arc::new(move |_| Box::new(Port(decision))));
        host.runner().set_retry_delays_ms(vec![]);
        let ws = &entry.workspace_id;
        host.submit_user_input(ws, "browser-input", "Open an isolated browser.", None)
            .unwrap();
        let server = start_mock_server(vec![
            Box::new(|_| {
                sse_tool_call(
                    "browser-native-id",
                    "browser_session",
                    &json!({"action":"open","targetKey":CANARY}),
                )
            }),
            Box::new(|request| {
                assert!(!request.to_string().contains(CANARY));
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"unfinished\"}}]}\n\n"
                    .into()
            }),
        ]);
        let turn = host
            .tick_foreground(
                ws,
                &mock_model(&server.endpoint),
                json!({}),
                &CancellationToken::new(),
            )
            .await
            .unwrap()
            .last_turn
            .unwrap();
        assert_eq!(turn.tool_calls, 1);
        let trace: Value = serde_json::from_slice(
            &std::fs::read(turn_trace_path(home.path(), ws, &turn.turn_id).unwrap()).unwrap(),
        )
        .unwrap();
        let checkpoint = &trace["providerCheckpoint"]["messages"];
        assert_eq!(
            checkpoint[0]["tool_calls"][0]["function"]["arguments"],
            r#"{"action":"open"}"#
        );
        assert_eq!(checkpoint[1]["tool_call_id"], "browser-native-id");
        let rounds = trace["rounds"].as_array().unwrap();
        assert!(
            rounds.iter().any(|r| r["toolCalls"]
                .as_array()
                .is_some_and(|calls| calls.iter().any(|c| c["effectStatus"] == expected))),
            "missing {expected} in trace"
        );
        fn scan(dir: &Path) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    scan(&path);
                } else {
                    let bytes = std::fs::read(&path).unwrap();
                    assert!(
                        !bytes.windows(CANARY.len()).any(|w| w == CANARY.as_bytes()),
                        "{}",
                        path.display()
                    );
                }
            }
        }
        scan(home.path());
    }
}

#[tokio::test]
async fn browser_revoked_between_preflight_and_first_physical_send() {
    exercise(false).await;
}

#[tokio::test]
async fn browser_revoked_after_failed_attempt_before_retry() {
    exercise(true).await;
}

const PIXELS: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGPgMSgBAAD8ALHFwLIdAAAAAElFTkSuQmCC";

struct BrowserFixture {
    home: tempfile::TempDir,
    _workspace: tempfile::TempDir,
    host: crate::NativeProjectHost,
    bot: String,
    turn: String,
    core: String,
    checkpoint: provider_checkpoint::ProviderCheckpoint,
}

fn browser_fixture() -> BrowserFixture {
    let home = tempfile::tempdir().unwrap();
    crate::test_model::seed_injected_model(home.path());
    let workspace = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host
        .bind_workspace(workspace.path(), Some("Browser replay"))
        .unwrap();
    let bot = entry.workspace_id;
    let turn = profile.agent_conversation_id.unwrap();
    let policy = PolicyStore::new(home.path());
    let now = crate::now_iso();
    policy
        .initialize(peer_protocol::LocalAccessLevel::AskBeforeLocal, &now, None)
        .unwrap();
    policy.read_or_register(&bot, &now).unwrap();
    host.submit_user_input(&bot, "input", "inspect chart", None)
        .unwrap();
    let core = format!("tc-{}", uuid::Uuid::new_v4());
    let dir = home.path().join("conversations");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(format!("{turn}.jsonl")))
        .unwrap();
    let native = "original-provider-id";
    let pixels = STANDARD.decode(PIXELS).unwrap();
    let expires_at = chrono::Utc::now().timestamp() + 600;
    let capture = ImageCapture {
        owner_bot_id: bot.clone(),
        conversation_id: turn.clone(),
        tool_call_id: core.clone(),
        grant_id: "fixture-grant".into(),
        document_epoch: 1,
        logical_width: 1,
        logical_height: 1,
        dpr: 1.,
        crop_scale_transform: [1., 0., 0., 1., 0., 0.],
        sensitivity_class: SensitivityClass::D2,
        expires_at,
    };
    let artifact = ToolArtifactStore::new(home.path())
        .publish_browser_image(capture, &pixels, Some(&pixels), &|| false)
        .unwrap();
    policy
        .bind_browser_image(&ImageGrantBinding {
            related_origins: vec![],
            grant_id: "fixture-grant".into(),
            workspace_id: bot.clone(),
            conversation_id: turn.clone(),
            tool_call_id: core.clone(),
            origin: destination(
                "https://example.test",
                peer_protocol::browser::TargetKind::ManagedIsolated,
                "profile",
            )
            .unwrap(),
            policy_revision: policy.read_existing(&bot).unwrap().revision,
            artifact: artifact.clone(),
            expires_at,
            rule: None,
        })
        .unwrap();
    let content = json!({"browserImageArtifact":artifact,"summary":"Synthetic chart"}).to_string();
    let checkpoint = json!({"conversationId":turn,"anchors":[],"provider":"mock","providerId":"mock","model":"test","route":"responses","messages":[
            {"role":"assistant","content":null,"tool_calls":[{"type":"function","id":native,"function":{"name":"browser_observe","arguments":"{}"}}]},
            provider_checkpoint::checkpoint_result(native,&core,"browser_observe","local.browser.observe",&content)]});
    BrowserFixture {
        home,
        _workspace: workspace,
        host,
        bot,
        turn,
        core,
        checkpoint: serde_json::from_value(checkpoint).unwrap(),
    }
}

fn gemini_response(part: Value) -> (u16, &'static str, String) {
    let event = json!({"candidates":[{"content":{"role":"model","parts":[part]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":5,"totalTokenCount":17}});
    (200, "text/event-stream", format!("data: {event}\n\n"))
}

#[tokio::test]
async fn gemini_browser_signature_is_live_only_and_cold_failure_preserves_evidence() {
    let f = browser_fixture();
    let canonical = json!({"messages": f.checkpoint.canonical_messages().unwrap()});
    let original = serde_json::to_vec(&f.checkpoint).unwrap();
    let signature = uuid::Uuid::new_v4().to_string();
    let issued = signature.clone();
    let server = start_http_mock_server(vec![
        Box::new(move |_| {
            gemini_response(
                json!({"functionCall":{"name":"browser_observe","args":{},"id":"original-provider-id"},"thoughtSignature":issued}),
            )
        }),
        Box::new(|_| gemini_response(json!({"text":"live observation received"}))),
        Box::new(|_| gemini_response(json!({"text":"new turn received"}))),
    ]);
    let make_model = |name: &str| {
        NativeModel::new(
            ModelConfig {
                model: name.into(),
                provider: "google".into(),
                endpoint: server.endpoint.clone(),
                wire: Wire::Gemini,
                generation: GenerationOptions {
                    supports_vision: true,
                    ..Default::default()
                },
            },
            None,
            std::time::Duration::from_secs(5),
        )
        .unwrap()
    };
    let cancel = CancellationToken::new();
    let tools = json!([]);
    let policy = || {
        Some(BrowserHistory {
            workspace: &f.bot,
            text_only: false,
        })
    };
    for name in ["gemini-3-pro", "gemini-4-pro"] {
        let model = make_model(name);
        let error = model
            .prepare_browser_history(
                f.home.path(),
                &f.turn,
                "system",
                &canonical,
                &tools,
                &LiveHistory::default(),
                &cancel,
                policy(),
            )
            .await
            .err()
            .expect("unsigned cold continuation");
        assert_eq!(error.code, "browser_provider_continuation_unavailable");
    }
    assert!(server.requests.lock().unwrap().is_empty());
    assert_eq!(serde_json::to_vec(&f.checkpoint).unwrap(), original);
    let data: Value =
        serde_json::from_str(canonical["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(data["summary"], "Synthetic chart");
    let artifact = serde_json::from_value(data["browserImageArtifact"].clone()).unwrap();
    let grant = PolicyStore::new(f.home.path())
        .browser_image_gate(&f.bot)
        .unwrap();
    let record = grant.resolve(&f.bot, &f.turn, &f.core).unwrap();
    assert_eq!(record.artifact, artifact);
    let (_, saved) = ToolArtifactStore::new(f.home.path())
        .read_browser_pixels(
            &artifact,
            &peer_store::browser_image::ImageAccess {
                owner_bot_id: &f.bot,
                conversation_id: &f.turn,
                tool_call_id: &f.core,
                grant_active: &|id| id == record.grant_id,
            },
            &|| false,
        )
        .unwrap();
    drop(grant);
    assert_eq!(saved, STANDARD.decode(PIXELS).unwrap());
    let model = make_model("gemini-3-pro");
    let question = json!({"messages":[{"role":"user","content":"inspect chart"}]});
    let mut issued_turn = model
        .turn("system", &question, &tools, &cancel)
        .await
        .unwrap();
    let mut live = LiveHistory::default();
    live.remember_projected_turn(
        &canonical,
        std::slice::from_ref(&f.core),
        &mut issued_turn,
        |name| {
            (name == "browser_observe")
                .then_some(peer_protocol::browser::BrowserCapability::Observe)
        },
    )
    .unwrap();
    let request = model
        .prepare_browser_history(
            f.home.path(),
            &f.turn,
            "system",
            &canonical,
            &tools,
            &live,
            &cancel,
            policy(),
        )
        .await
        .unwrap();
    assert_eq!(
        request.send(&cancel).await.unwrap().content,
        "live observation received"
    );
    let next = json!({"messages":[{"role":"user","content":"What is next?"}]});
    assert_eq!(
        model
            .turn("system", &next, &tools, &cancel)
            .await
            .unwrap()
            .content,
        "new turn received"
    );
    let captured = server.requests.lock().unwrap();
    assert_eq!(captured.len(), 3);
    let parts: Vec<_> = captured[1]["contents"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|m| m["parts"].as_array().unwrap())
        .collect();
    let call = parts
        .iter()
        .find(|p| p.get("functionCall").is_some())
        .unwrap();
    let result = &parts
        .iter()
        .find(|p| p.get("functionResponse").is_some())
        .unwrap()["functionResponse"];
    assert_eq!(call["thoughtSignature"], signature);
    assert_eq!(result["id"], call["functionCall"]["id"]);
    assert_eq!(result["id"], "original-provider-id");
    assert!(
        result["response"]["result"]
            .as_str()
            .unwrap()
            .contains("Synthetic chart")
    );
    assert_eq!(
        STANDARD
            .decode(result["parts"][0]["inlineData"]["data"].as_str().unwrap())
            .unwrap(),
        saved
    );
    let disk = String::from_utf8(original).unwrap();
    assert!(!disk.contains(&signature) && !disk.contains(PIXELS));
}

#[tokio::test]
async fn signed_browser_dialog_cannot_reintroduce_private_prompt_input() {
    const SECRET: &str = "synthetic-dialog-input-private-7163";
    let f = browser_fixture();
    let server = start_http_mock_server(vec![
        Box::new(|_| {
            gemini_response(json!({"thoughtSignature":"synthetic-provider-signature",
                "functionCall":{"id":"original-native","name":"browser_dialog","args":{"action":"accept","promptText":SECRET}}}))
        }),
        Box::new(|_| gemini_response(json!({"text":"received"}))),
    ]);
    let cancel = CancellationToken::new();
    let model = NativeModel::new(
        ModelConfig {
            model: "gemini-3-pro".into(),
            provider: "google".into(),
            endpoint: server.endpoint.clone(),
            wire: Wire::Gemini,
            generation: Default::default(),
        },
        None,
        std::time::Duration::from_secs(5),
    )
    .unwrap();
    let question = json!({"messages":[{"role":"user","content":"Handle the dialog."}]});
    let tools = json!([]);
    let mut issued = model
        .turn("system", &question, &tools, &cancel)
        .await
        .unwrap();
    let safe = peer_runtime::providers::browser::argument_record(
        "local.browser.dialog",
        &issued.calls[0].arguments,
    )
    .unwrap();
    let canonical = json!({"messages":[
        {"role":"assistant","content":null,"toolCalls":[{"id":"core-dialog","name":"browser_dialog","arguments":safe.to_string()}]},
        {"role":"tool","toolCallId":"core-dialog","name":"browser_dialog","content":"Dialog closed."}
    ]});
    let mut live = LiveHistory::default();
    let err = live
        .remember_projected_turn(&canonical, &["core-dialog".into()], &mut issued, |name| {
            (name == "browser_dialog").then_some(peer_protocol::browser::BrowserCapability::Dialog)
        })
        .unwrap_err();
    assert_eq!(err.code, "browser_provider_continuation_unavailable");
    let err = model
        .prepare_browser_history(
            f.home.path(),
            &f.turn,
            "system",
            &canonical,
            &tools,
            &live,
            &cancel,
            Some(BrowserHistory {
                workspace: &f.bot,
                text_only: true,
            }),
        )
        .await
        .err()
        .expect("private signed call must stop locally");
    assert_eq!(err.code, "browser_provider_continuation_unavailable");
    assert_eq!(server.requests.lock().unwrap().len(), 1);
    assert!(!canonical.to_string().contains(SECRET));
    let requests = server.requests.lock().unwrap();
    assert!(
        !requests.iter().any(|r| r.to_string().contains(SECRET)),
        "private synthetic input returned in a signed provider continuation"
    );
}

async fn exercise(retry: bool) {
    let BrowserFixture {
        home,
        _workspace,
        host,
        bot,
        turn,
        core,
        checkpoint,
    } = browser_fixture();
    let rows = checkpoint.canonical_messages().unwrap();
    let policy = PolicyStore::new(home.path());
    let mut handlers: Vec<HttpScriptHandler> = Vec::new();
    if retry {
        let data_home = home.path().to_owned();
        let owner = bot.clone();
        handlers.push(Box::new(move |request| {
            assert!(
                request.to_string().contains(PIXELS),
                "admitted first attempt contained no pixels"
            );
            PolicyStore::new(&data_home)
                .revoke_browser_image(&owner, "fixture-grant")
                .unwrap();
            (503, "application/json", "{}".into())
        }));
    }
    handlers.push(Box::new(|request|{
            assert!(!request.to_string().contains("base64,"));
            assert!(!request.to_string().contains("input_image"));
            assert!(request["input"].as_array().unwrap().iter().any(|r| r["call_id"]=="original-provider-id" && r["output"].as_str().is_some_and(|s|s.contains("VISION_UNSUPPORTED_TEXT_ONLY"))));
            (200,"text/event-stream","data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}]}}\n\n".into())
        }));
    let server = start_http_mock_server(handlers);
    let model = NativeModel::new(
        ModelConfig {
            model: "test".into(),
            provider: "openai".into(),
            endpoint: server.endpoint.clone(),
            wire: Wire::Responses,
            generation: GenerationOptions {
                supports_vision: true,
                ..Default::default()
            },
        },
        None,
        std::time::Duration::from_secs(5),
    )
    .unwrap();
    let cancel = CancellationToken::new();
    let tools = json!([]);
    let live = LiveHistory::default();
    let hist = json!({"messages":rows});
    let image_request = model
        .prepare_browser_history(
            home.path(),
            &turn,
            "system",
            &hist,
            &tools,
            &live,
            &cancel,
            Some(BrowserHistory {
                workspace: &bot,
                text_only: false,
            }),
        )
        .await
        .unwrap();
    if !retry {
        image_request.check_project_context_estimate().unwrap();
        policy.revoke_browser_image(&bot, "fixture-grant").unwrap();
        let denied = image_request
            .send(&cancel)
            .await
            .err()
            .expect("stale request must fail");
        assert_eq!(
            denied.code,
            peer_runtime::model::BROWSER_IMAGE_ADMISSION_CHANGED
        );
        assert!(server.requests.lock().unwrap().is_empty());
    }
    let memory = MemorySendContext {
        bot_id: "fixture".into(),
        revocations: Some([0, 0]),
        workspace_path: Default::default(),
        turn_id: "turn".into(),
        explicit_refs: vec![],
        epoch: 0,
        initially_allowed: false,
        lease_epoch: None,
        safe_prompt: "system".into(),
        dynamic: String::new(),
        safe_dynamic: String::new(),
        matter: None,
        matter_context: String::new(),
        memory_refs: vec![],
        memory_free_attempt: AtomicBool::new(true),
        memory_anchors_revoked: false,
        direct_projection: None,
        progress_reminder: None,
        foreground_hint: Mutex::new(None),
        memory_free_calls: [core].into(),
        dispatch_receipts: Default::default(),
    };
    host.runner().set_retry_delays_ms(vec![1]);
    let (answer, _) = host
        .runner()
        .call_model_with_retry(
            &model,
            &bot,
            &turn,
            "system",
            ModelRequestShape::Standard,
            &rows,
            &tools,
            &live,
            &mut RuntimeUsageAccounting::default(),
            &mut ModelTrace::default(),
            &cancel,
            (&turn, 0, &SectionFingerprints::default()),
            &memory,
        )
        .await
        .unwrap();
    assert_eq!(answer.content, "ok");
    assert_ne!(answer.request_fingerprint, image_request.fingerprint());
    assert_eq!(
        server.requests.lock().unwrap().len(),
        if retry { 2 } else { 1 }
    );
}
