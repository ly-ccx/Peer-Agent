//! Real managed Chromium -> Vault artifact -> native model request -> HTTP receiver.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use peer_runtime::model::{
    BrowserHistory, LiveHistory, ModelConfig, NativeModel,
    wire::{GenerationOptions, Wire},
};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
#[path = "../../../peer-browser/tests/fixture/mod.rs"]
mod page;

async fn receive_request(listener: TcpListener) -> Value {
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut headers = Vec::new();
    while !headers.ends_with(b"\r\n\r\n") {
        headers.push(socket.read_u8().await.unwrap());
        assert!(headers.len() < 32768);
    }
    let len = std::str::from_utf8(&headers)
        .unwrap()
        .lines()
        .find_map(|s| {
            s.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|s| s.trim().parse::<usize>().unwrap())
        })
        .unwrap();
    let mut payload = vec![0; len];
    socket.read_exact(&mut payload).await.unwrap();
    // The receiver's only job is to attest to the request bytes.
    socket
        .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
        .await
        .unwrap();
    serde_json::from_slice(&payload).unwrap()
}

#[tokio::test]
#[ignore = "requires an installed Chromium executable"]
async fn f12_real_canvas_artifact_through_four_http_wires() {
    let origin = page::Fixture::start("127.0.0.1", None).await.unwrap();
    assert_ne!(origin.port, 0);
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    fixture(home.path(), cwd.path());
    let runtime = NativeConversationRuntime::new(
        home.path(),
        ConversationAccess::for_bot(home.path(), WS).unwrap(),
    );
    let mut allow = Decision {
        next: LocalPermissionDecision::Approve,
        prompts: vec![],
    };
    let ids = [
        "local.browser.session".into(),
        "local.browser.navigate".into(),
        "local.browser.observe".into(),
        "local.browser.interact".into(),
    ];
    let cancel = CancellationToken::new();
    let mut direct = runtime
        .begin_direct_turn(
            DirectTurnOptions {
                workspace_id: WS,
                workspace: cwd.path(),
                conversation_id: BOT,
                turn_id: "f12",
                host_epoch: "test-browser",
                holds_lease: &|| true,
                allowlist: &ids,
            },
            &mut allow,
            None,
            &cancel,
        )
        .await
        .unwrap();
    let call = |name: &str, args: Value| ModelToolCall {
        name: name.into(),
        arguments: args,
        native_chat: None,
    };
    let opened = direct
        .execute(call("browser_session", json!({"action":"open"})))
        .await
        .unwrap()
        .result;
    assert_eq!(opened["status"], "success", "{opened}");
    let profile = &opened["output"]["profileId"];
    let navigated=direct.execute(call("browser_navigate",json!({"url":format!("{}/canvas?code=QUERY-PRIVATE-CANARY#FRAGMENT-PRIVATE-CANARY",origin.origin),"profileId":profile,"localPreview":true}))).await.unwrap().result;
    assert_eq!(navigated["status"], "success", "{navigated}");
    assert!(
        origin
            .paths()
            .iter()
            .any(|s| s == "/canvas?code=QUERY-PRIVATE-CANARY")
    );
    let core = format!("tc-{}", uuid::Uuid::new_v4());
    let native = "canvas-native-id";
    let captured=direct.execute_with_id(core.clone(),call("browser_observe",json!({"origin":origin.origin,"profileId":profile,"localPreview":true,"screenshot":true}))).await.unwrap().result;
    assert_eq!(captured["status"], "success", "{captured}");
    let policy = PolicyStore::new(home.path());
    let binding = policy
        .browser_image_gate(WS)
        .unwrap()
        .resolve(WS, BOT, &core)
        .unwrap();
    let (meta, expected) = peer_store::ToolArtifactStore::new(home.path())
        .read_browser_pixels(
            &binding.artifact,
            &peer_store::browser_image::ImageAccess {
                owner_bot_id: WS,
                conversation_id: BOT,
                tool_call_id: &core,
                grant_active: &|id| id == binding.grant_id,
            },
            &|| false,
        )
        .unwrap();
    let sha = meta.model.unwrap().sha256;
    assert_eq!(format!("{:x}", Sha256::digest(&expected)), sha);
    let history = json!({"messages":[{"role":"assistant","content":null,"toolCalls":[{"id":core,"name":"browser_observe","arguments":"{}","browserProviderCallId":native}]},
        {"role":"tool","name":"browser_observe","toolCallId":core,"browserProviderCallId":native,"content":captured["output"].to_string()}]});
    for (wire, vision) in [
        (Wire::Responses, true),
        (Wire::Anthropic, true),
        (Wire::Gemini, true),
        (Wire::Chat, true),
        (Wire::Responses, false),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
        let receiver = tokio::spawn(receive_request(listener));
        let model = NativeModel::new(
            ModelConfig {
                model: "canvas-fixture".into(),
                provider: "fixture".into(),
                endpoint,
                wire,
                generation: GenerationOptions {
                    supports_vision: vision,
                    ..Default::default()
                },
            },
            None,
            Duration::from_secs(5),
        )
        .unwrap();
        let req = model
            .prepare_browser_history(
                home.path(),
                BOT,
                "",
                &history,
                &json!([]),
                &LiveHistory::default(),
                &cancel,
                Some(BrowserHistory {
                    workspace: WS,
                    text_only: false,
                }),
            )
            .await
            .unwrap();
        assert!(req.send(&cancel).await.is_err());
        let body = tokio::time::timeout(Duration::from_secs(3), receiver)
            .await
            .unwrap()
            .unwrap();
        if !vision || wire == Wire::Chat {
            let text = body.to_string();
            assert!(
                !text.contains("base64")
                    && !text.contains("input_image")
                    && !text.contains("inlineData")
            );
            assert!(text.contains("VISION_UNSUPPORTED_TEXT_ONLY") && text.contains(native));
            assert!(!text.contains(r#""role":"user""#));
            continue;
        }
        let encoded = match wire {
            Wire::Responses => {
                let out = &body["input"][1];
                assert_eq!(out["call_id"], native);
                out["output"][1]["image_url"]
                    .as_str()
                    .unwrap()
                    .strip_prefix("data:image/webp;base64,")
                    .unwrap()
            }
            Wire::Anthropic => {
                let out = body["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|m| m["content"].as_array().into_iter().flatten())
                    .find(|p| p["type"] == "tool_result")
                    .unwrap();
                assert_eq!(out["tool_use_id"], native);
                out["content"][1]["source"]["data"].as_str().unwrap()
            }
            Wire::Gemini => {
                let out = &body["contents"][1]["parts"][0]["functionResponse"];
                assert_eq!(out["id"], native);
                out["parts"][0]["inlineData"]["data"].as_str().unwrap()
            }
            _ => unreachable!(),
        };
        let bytes = STANDARD.decode(encoded).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(&bytes)), sha);
        let rgb = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(rgb.get_pixel(12, 12).0, [13, 77, 141]);
    }
    let canvas_ref = captured["output"]["text"]
        .as_str()
        .unwrap()
        .lines()
        .find(|line| line.contains("Canvas") && line.contains("@e"))
        .and_then(|line| line.split_whitespace().last())
        .unwrap();
    let pointer = |width| {
        call(
            "browser_interact",
            json!({"action":"canvas_click","captureCallId":core,
        "snapshotRev":captured["output"]["snapshotRev"],"ref":canvas_ref,"profileId":profile,
        "origin":origin.origin,"localPreview":true,"imageWidth":width,"imageHeight":meta.model_height,"x":12,"y":18}),
        )
    };
    let denied = direct
        .execute(pointer(meta.model_width + 1))
        .await
        .unwrap()
        .result;
    assert_eq!(denied["error"]["code"], "STALE_ELEMENT_REF", "{denied}");
    let clicked = direct
        .execute(pointer(meta.model_width))
        .await
        .unwrap()
        .result;
    assert_eq!(clicked["status"], "success", "{clicked}");
    let refreshed = direct
        .execute(call(
            "browser_observe",
            json!({"profileId":profile,"origin":origin.origin,"localPreview":true}),
        ))
        .await
        .unwrap()
        .result;
    assert!(
        refreshed["output"]["text"]
            .as_str()
            .unwrap()
            .contains("Canvas receipt 12,18 count 1"),
        "{refreshed}"
    );
    let stale = direct
        .execute(pointer(meta.model_width))
        .await
        .unwrap()
        .result;
    assert_eq!(stale["error"]["code"], "STALE_ELEMENT_REF", "{stale}");
    assert_eq!(stale["output"]["observation"]["untrusted"], true, "{stale}");
    direct.finish().await.unwrap();
    origin.close().await;
}

fn core_rss() -> u64 {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let id = Pid::from_u32(std::process::id());
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[id]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    system.process(id).expect("current test host").memory()
}

/// Only the OS process groups named in this test's private lease manifests are measured.
#[cfg(unix)]
fn owned_group_memory(groups: &[u32]) -> (usize, u64) {
    let ps = std::process::Command::new("ps")
        .args(["-axo", "pgid=,rss="])
        .output()
        .unwrap();
    assert!(ps.status.success());
    String::from_utf8(ps.stdout)
        .unwrap()
        .lines()
        .fold((0, 0), |(count, bytes), line| {
            let mut fields = line.split_whitespace();
            let group = fields.next().unwrap().parse().unwrap();
            if groups.contains(&group) {
                (
                    count + 1,
                    bytes + fields.next().unwrap().parse::<u64>().unwrap() * 1024,
                )
            } else {
                (count, bytes)
            }
        })
}

fn four_soak_bots(
    home: &Path,
    checkout: &Path,
) -> Vec<(NativeConversationRuntime, String, String)> {
    let policy = PolicyStore::new(home);
    policy
        .initialize(peer_protocol::LocalAccessLevel::AskBeforeLocal, AT, None)
        .unwrap();
    let mut bots = Vec::new();
    for n in 0..4 {
        let ws = format!("soak-workspace-{n}");
        let bot = format!("soak-bot-{n}");
        ConversationStore::new(home)
            .create_project_conversation(
                &NewProjectConversation {
                    id: Some(&bot),
                    title: &bot,
                    workspace_id: &ws,
                    workspace_path: checkout.to_str(),
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: AT,
                },
                None,
                None,
            )
            .unwrap();
        let dir = home.join("projects").join(&ws);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("profile.json"),json!({"workspaceId":ws,"agentConversationId":bot,"displayName":"Soak Bot","avatar":{}}).to_string()).unwrap();
        policy.read_or_register(&ws, AT).unwrap();
        bots.push((
            NativeConversationRuntime::new(home, ConversationAccess::for_bot(home, &ws).unwrap()),
            ws,
            bot,
        ));
    }
    bots
}

// Control process for P07. Use the same principals, policy, projection, durable
// claims and ordinary teardown. The original cold RSS gate includes the first
// browser use; these separate measurements only diagnose that baseline.
#[tokio::test]
#[ignore = "release RSS diagnostic, run as a standalone process"]
async fn four_bot_cold_claim_without_browser_dispatch() {
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let fixture = page::Fixture::start("127.0.0.1", None).await.unwrap();
    let bots = four_soak_bots(home.path(), checkout.path());
    let allowlist = ["session", "navigate", "observe"].map(|name| format!("local.browser.{name}"));
    let cancel = CancellationToken::new();
    let ready = tokio::sync::Barrier::new(bots.len());
    let measured = tokio::sync::Barrier::new(bots.len());
    let initial = core_rss();
    for round in 0..2 {
        let turn_id = format!("soak-turn-{round}");
        let run = async |(runtime, ws, bot): &(NativeConversationRuntime, String, String)| {
            let mut decisions = Decision {
                next: LocalPermissionDecision::Approve,
                prompts: vec![],
            };
            let turn = runtime
                .begin_direct_turn(
                    DirectTurnOptions {
                        workspace_id: ws,
                        workspace: checkout.path(),
                        conversation_id: bot,
                        turn_id: &turn_id,
                        host_epoch: "soak-host",
                        holds_lease: &|| true,
                        allowlist: &allowlist,
                    },
                    &mut decisions,
                    None,
                    &cancel,
                )
                .await
                .unwrap();
            if ready.wait().await.is_leader() {
                println!("control round={} all_claimed_rss={}", round + 1, core_rss());
            }
            measured.wait().await;
            turn.finish().await.unwrap();
        };
        futures_util::future::join_all(bots.iter().map(run)).await;
        println!(
            "control round={} initial_rss={initial} settled_rss={}",
            round + 1,
            core_rss()
        );
    }
    assert!(fixture.paths().is_empty());
    assert!(
        !home
            .path()
            .join("project-runtime/browser-profiles")
            .exists()
    );
    fixture.close().await;
}

#[tokio::test]
#[ignore = "4 concurrent real managed browsers for 100 rounds"]
async fn four_bot_profile_and_rss_soak() {
    use std::time::Instant;
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let fixture = page::Fixture::start("127.0.0.1", None).await.unwrap();
    let calls = [
        "local.browser.session".into(),
        "local.browser.navigate".into(),
        "local.browser.observe".into(),
    ];
    let bots = four_soak_bots(home.path(), checkout.path());
    let cancel = CancellationToken::new();
    let initial = core_rss();
    let mut peak = initial;
    let mut cold = vec![];
    let mut observe = vec![];
    let mut settled = vec![];
    for round in 0..100 {
        let round_start = Instant::now();
        let turn = format!("soak-turn-{round}");
        let observed = tokio::sync::Barrier::new(4);
        let measured = tokio::sync::Barrier::new(4);
        let run = async |(runtime, ws, bot): &(NativeConversationRuntime, String, String)| {
            let mut decisions = Decision {
                next: LocalPermissionDecision::Approve,
                prompts: vec![],
            };
            let mut direct = runtime
                .begin_direct_turn(
                    DirectTurnOptions {
                        workspace_id: ws,
                        workspace: checkout.path(),
                        conversation_id: bot,
                        turn_id: &turn,
                        host_epoch: "soak-host",
                        holds_lease: &|| true,
                        allowlist: &calls,
                    },
                    &mut decisions,
                    None,
                    &cancel,
                )
                .await
                .unwrap();
            let call = |name: &str, arguments| ModelToolCall {
                name: name.into(),
                arguments,
                native_chat: None,
            };
            let start = Instant::now();
            let opened = direct
                .execute(call("browser_session", json!({"action":"open"})))
                .await
                .unwrap()
                .result;
            let startup = start.elapsed().as_micros();
            assert_eq!(opened["status"], "success", "{opened}");
            let profile = &opened["output"]["profileId"];
            let nonce = format!("{bot}-{round}");
            for path in [format!("/seed?id={nonce}"), "/receipt".into()] {
                let nav=direct.execute(call("browser_navigate",json!({"url":format!("{}{path}",fixture.origin),"profileId":profile,"localPreview":true}))).await.unwrap().result;
                assert_eq!(nav["status"], "success", "{nav}");
            }
            let start = Instant::now();
            let obs = direct
                .execute(call(
                    "browser_observe",
                    json!({"origin":fixture.origin,"profileId":profile,"localPreview":true}),
                ))
                .await
                .unwrap()
                .result;
            let elapsed = start.elapsed().as_micros();
            assert_eq!(obs["status"], "success", "{obs}");
            assert!(
                obs["output"]["text"]
                    .as_str()
                    .is_some_and(|s| s.contains(&format!("Receipt {nonce}"))),
                "{obs}"
            );
            observed.wait().await;
            let profile = profile.as_str().unwrap();
            let manifest: Value = serde_json::from_slice(
                &fs::read(
                    home.path()
                        .join("project-runtime/browser-profiles")
                        .join(profile)
                        .join(".peer-browser-lease-v1"),
                )
                .unwrap(),
            )
            .unwrap();
            assert_eq!(manifest["owner"]["pid"], std::process::id());
            let pid = u32::try_from(manifest["process"]["pid"].as_u64().unwrap()).unwrap();
            #[cfg(unix)]
            let tree_rss = {
                let (count, bytes) = owned_group_memory(&[pid]);
                assert!(count >= 2 && bytes > 0);
                bytes
            };
            #[cfg(not(unix))]
            let tree_rss = 0u64;
            measured.wait().await;
            let sampled = core_rss();
            let start = Instant::now();
            let paused = direct
                .execute(call("browser_session", json!({"action":"pause"})))
                .await
                .unwrap()
                .result;
            let drained = start.elapsed().as_micros();
            assert_eq!(paused["status"], "success", "{paused}");
            direct.finish().await.unwrap();
            (startup, elapsed, drained, sampled, pid, tree_rss)
        };
        let samples = futures_util::future::join_all(bots.iter().map(run)).await;
        let groups: Vec<_> = samples.iter().map(|s| s.4).collect();
        let browser_bytes = samples.iter().map(|s| s.5).sum::<u64>();
        for (start, obs, drained, rss, _, _) in samples {
            cold.push(start);
            observe.push(obs);
            settled.push(drained);
            peak = peak.max(rss);
        }
        assert_eq!(
            fs::read_dir(home.path().join("project-runtime/browser-profiles"))
                .unwrap()
                .count(),
            0,
            "round {round}"
        );
        #[cfg(unix)]
        tokio::time::timeout(Duration::from_secs(5), async {
            while owned_group_memory(&groups).0 != 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("owned process groups must be empty before opening the next round");
        #[cfg(not(unix))]
        {
            use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
            let pids: Vec<_> = groups.into_iter().map(Pid::from_u32).collect();
            let mut system = System::new();
            system.refresh_processes_specifics(
                ProcessesToUpdate::Some(&pids),
                true,
                ProcessRefreshKind::nothing(),
            );
            assert!(pids.iter().all(|pid| system.process(*pid).is_none()));
        }
        if round == 0 || (round + 1) % 10 == 0 {
            println!(
                "round {} coreSettledBytes={} activeBrowserTreeBytes={browser_bytes}",
                round + 1,
                core_rss()
            );
        }
        println!(
            "completed round {} with four isolated receipts in {} ms",
            round + 1,
            round_start.elapsed().as_millis()
        );
    }
    assert_eq!(
        fixture
            .paths()
            .iter()
            .filter(|p| p.as_str() == "/receipt")
            .count(),
        400
    );
    fixture.close().await;
    let final_rss = core_rss();
    let percentiles = |samples: &mut [u128]| {
        samples.sort_unstable();
        json!({"n":samples.len(),"p50Ms":samples[samples.len().div_ceil(2)-1] as f64/1000.,
            "p95Ms":samples[(95*samples.len()).div_ceil(100)-1] as f64/1000.})
    };
    println!(
        "{}",
        json!({"rounds":100,"bots":4,"cold":percentiles(&mut cold),"observe":percentiles(&mut observe),
        "pause":percentiles(&mut settled),"rssBytes":{"initial":initial,"peak":peak,"settled":final_rss}})
    );
    assert!(
        final_rss as f64 / (initial as f64) < 1.15,
        "settled RSS exceeded the 15% gate"
    );
}

#[tokio::test]
#[ignore = "requires an installed Chromium executable"]
async fn b14_transfer_uses_approved_file_and_separate_publication_grant() {
    let server = page::Fixture::start("127.0.0.1", None).await.unwrap();
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let work = checkout.path().canonicalize().unwrap();
    fixture(home.path(), &work);
    let selected = work.join("synthetic-upload.txt");
    fs::write(&selected, b"Isolated upload fixture.").unwrap();
    let runtime = NativeConversationRuntime::new(
        home.path(),
        ConversationAccess::for_bot(home.path(), WS).unwrap(),
    );
    struct Picker<'a> {
        home: &'a Path,
        selected: &'a Path,
    }
    impl PermissionInput for Picker<'_> {
        fn decide<'a>(
            &'a mut self,
            prompt: Value,
            _: &'a CancellationToken,
        ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
            if prompt["arguments"]["action"] == "upload" {
                peer_runtime::providers::browser::upload::check_selection(
                    self.home,
                    &prompt["approval"],
                    self.selected,
                    true,
                )
                .unwrap();
            }
            Box::pin(async { LocalPermissionDecision::Approve })
        }
    }
    let mut decisions = Picker {
        home: home.path(),
        selected: &selected,
    };
    let cancel = CancellationToken::new();
    let ids = [
        "local.browser.session",
        "local.browser.navigate",
        "local.browser.observe",
        "local.browser.transfer",
    ]
    .map(str::to_owned);
    let mut direct = runtime
        .begin_direct_turn(
            DirectTurnOptions {
                workspace_id: WS,
                workspace: &work,
                conversation_id: BOT,
                turn_id: "transfer-round",
                host_epoch: "transfer-host",
                holds_lease: &|| true,
                allowlist: &ids,
            },
            &mut decisions,
            None,
            &cancel,
        )
        .await
        .unwrap();
    let call = |name: &str, args: Value| ModelToolCall {
        name: name.into(),
        arguments: args,
        native_chat: None,
    };
    let opened = direct
        .execute(call("browser_session", json!({"action":"open"})))
        .await
        .unwrap()
        .result;
    assert_eq!(opened["status"], "success", "{opened}");
    let profile = &opened["output"]["profileId"];
    let scoped = |mut args: Value| {
        args["origin"] = json!(server.origin);
        args["profileId"] = profile.clone();
        args["localPreview"] = json!(true);
        args
    };
    let nav = direct.execute(call("browser_navigate",json!({"profileId":profile,"localPreview":true,"url":format!("{}/transfer",server.origin)}))).await.unwrap().result;
    assert_eq!(nav["status"], "success", "{nav}");
    let ax = direct
        .execute(call("browser_observe", scoped(json!({}))))
        .await
        .unwrap()
        .result;
    assert_eq!(ax["status"], "success", "{ax}");
    let snapshot = &ax["output"];
    let field = snapshot["text"]
        .as_str()
        .unwrap()
        .lines()
        .find(|line| line.contains("Fixture upload") && line.contains("@e"))
        .unwrap_or_else(|| panic!("missing file reference in {snapshot}"))
        .split_whitespace()
        .last()
        .unwrap();
    let uploaded = direct.execute(call("browser_transfer",scoped(json!({"action":"upload","path":selected,"ref":field,"snapshotRev":snapshot["snapshotRev"]})))).await.unwrap().result;
    assert_eq!(uploaded["status"], "success", "{uploaded}");
    assert_eq!(
        uploaded["output"]["sha256"],
        format!("{:x}", Sha256::digest(b"Isolated upload fixture."))
    );
    let after = direct
        .execute(call("browser_observe", scoped(json!({}))))
        .await
        .unwrap()
        .result;
    assert!(
        after["output"]["text"]
            .as_str()
            .is_some_and(|s| s.contains("Upload verified")),
        "{after}"
    );
    assert!(!server.paths().iter().any(|p| p == "/transfer-file"));
    let captured = direct
        .execute(call(
            "browser_transfer",
            scoped(json!({"action":"download","url":format!("{}/transfer-file",server.origin)})),
        ))
        .await
        .unwrap()
        .result;
    assert_eq!(captured["status"], "success", "{captured}");
    let header = &captured["output"];
    assert_eq!(
        header["sha256"],
        format!("{:x}", Sha256::digest(b"Synthetic fixture bytes."))
    );
    assert_eq!(header["extraConfirmationRequired"], true);
    assert!(header.get("artifactRef").is_none());
    let publish = |confirmed| {
        scoped(
            json!({"action":"publish_download","transferRef":header["transferRef"],"captureCallId":header["captureCallId"],"sha256":header["sha256"],"confirmExecutable":confirmed}),
        )
    };
    let denied = direct
        .execute(call("browser_transfer", publish(false)))
        .await
        .unwrap()
        .result;
    assert_ne!(denied["status"], "success", "{denied}");
    let published = direct
        .execute(call("browser_transfer", publish(true)))
        .await
        .unwrap()
        .result;
    assert_eq!(published["status"], "success", "{published}");
    assert_eq!(
        published["output"]["artifactRef"]["sha256"],
        header["sha256"]
    );
    assert_eq!(
        server
            .paths()
            .iter()
            .filter(|p| *p == "/transfer-file")
            .count(),
        1
    );
    let policy = PolicyStore::new(home.path());
    let store = peer_store::ToolArtifactStore::new(home.path());
    let check = || {
        store.check_transfer_header(
            &policy.browser_image_gate(WS).unwrap(),
            WS,
            BOT,
            published["output"]["captureCallId"].as_str().unwrap(),
        )
    };
    let published_header = check().unwrap();
    assert_eq!(published_header.actual_mime, "text/plain");
    policy
        .revoke_browser_image(WS, &published_header.binding.grant_id)
        .unwrap();
    assert!(check().is_err());
    direct.finish().await.unwrap();
    server.close().await;
}

#[tokio::test]
#[ignore = "30 samples per action through an isolated real managed browser"]
async fn provider_observation_input_and_screenshot_samples() {
    sample_provider(false).await;
}

#[tokio::test]
#[ignore = "requires a managed Chromium executable and two approved loopback origins"]
async fn provider_cross_site_observation_samples() {
    sample_provider(true).await;
}

async fn sample_provider(cross_site: bool) {
    use std::time::Instant;
    let child = page::Fixture::start("localhost", None).await.unwrap();
    let server = page::Fixture::start("127.0.0.1", cross_site.then(|| child.origin.clone()))
        .await
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    fixture(home.path(), checkout.path());
    let runtime = NativeConversationRuntime::new(
        home.path(),
        ConversationAccess::for_bot(home.path(), WS).unwrap(),
    );
    let mut decisions = Decision {
        next: LocalPermissionDecision::Approve,
        prompts: vec![],
    };
    let ids = [
        "session", "navigate", "observe", "interact", "hover", "scroll",
    ]
    .map(|cap| format!("local.browser.{cap}"));
    let cancel = CancellationToken::new();
    let mut direct = runtime
        .begin_direct_turn(
            DirectTurnOptions {
                workspace_id: WS,
                workspace: checkout.path(),
                conversation_id: BOT,
                turn_id: "performance",
                host_epoch: "provider-samples",
                holds_lease: &|| true,
                allowlist: &ids,
            },
            &mut decisions,
            None,
            &cancel,
        )
        .await
        .unwrap();
    let call = |name: &str, arguments: Value| ModelToolCall {
        name: name.into(),
        arguments,
        native_chat: None,
    };
    let opened = direct
        .execute(call("browser_session", json!({"action":"open"})))
        .await
        .unwrap()
        .result;
    assert_eq!(opened["status"], "success", "{opened}");
    let profile = &opened["output"]["profileId"];
    let related = if cross_site {
        json!([{"origin":child.origin,"localPreview":true}])
    } else {
        json!([])
    };
    let nav = direct.execute(call("browser_navigate",json!({"url":format!("{}/sampling",server.origin),"profileId":profile,"localPreview":true,"relatedOrigins":related}))).await.unwrap().result;
    assert_eq!(nav["status"], "success", "{nav}");
    let scoped = |mut args: Value| {
        args["relatedOrigins"] = related.clone();
        args["profileId"] = profile.clone();
        args["origin"] = json!(server.origin);
        args["localPreview"] = json!(true);
        args
    };
    let mut samples = vec![];
    for i in 0..30 {
        let mut sample = json!({"sample":i+1});
        let start = Instant::now();
        let observed = direct
            .execute(call("browser_observe", scoped(json!({}))))
            .await
            .unwrap()
            .result;
        sample["observe_us"] = json!(start.elapsed().as_micros());
        assert_eq!(observed["status"], "success", "{observed}");
        let obs = &observed["output"];
        let ax = obs["text"].as_str().unwrap();
        assert_eq!(ax.contains("Compare delivery"), cross_site, "{ax}");
        let document_size = |sentinel: &str| {
            ax.split_once(sentinel)
                .and_then(|(_, text)| text.split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|digits| digits.parse::<u64>().ok())
                .unwrap_or_else(|| panic!("missing {sentinel} in {ax}"))
        };
        let html = document_size("Baseline bytes ")
            + if cross_site {
                document_size("Child bytes ")
            } else {
                0
            };
        sample["observation_output_bytes"] = json!(serde_json::to_vec(obs).unwrap().len());
        sample["ax_bytes"] = json!(ax.len());
        sample["outer_html_bytes"] = json!(html);
        let handle = |name: &str| {
            ax.lines()
                .find(|line| line.contains(name) && line.contains("@e"))
                .unwrap_or_else(|| panic!("missing {name}: {ax}"))
                .split_whitespace()
                .last()
                .unwrap()
                .to_owned()
        };
        let button = handle("Collect receipt");
        let notes = handle("Notes");
        let rev = &obs["snapshotRev"];
        for (metric, tool, args) in [
            (
                "hover_us",
                "browser_hover",
                json!({"ref":button,"snapshotRev":rev}),
            ),
            (
                "click_us",
                "browser_interact",
                json!({"action":"click","ref":button,"snapshotRev":rev}),
            ),
            (
                "type_us",
                "browser_interact",
                json!({"action":"type","ref":notes,"snapshotRev":rev,"text":"甲"}),
            ),
            (
                "scroll_us",
                "browser_scroll",
                json!({"x":0,"y":if i%2==0 {1} else {-1}}),
            ),
        ] {
            let start = Instant::now();
            let result = direct
                .execute(call(tool, scoped(args)))
                .await
                .unwrap()
                .result;
            sample[metric] = json!(start.elapsed().as_micros());
            assert_eq!(result["status"], "success", "{metric} {result}");
        }
        let start = Instant::now();
        let screenshot = direct
            .execute(call("browser_observe", scoped(json!({"screenshot":true}))))
            .await
            .unwrap();
        sample["screenshot_us"] = json!(start.elapsed().as_micros());
        assert_eq!(
            screenshot.result["status"], "success",
            "{}",
            screenshot.result
        );
        let id = screenshot.tool_call_id.as_str();
        let binding = PolicyStore::new(home.path())
            .browser_image_gate(WS)
            .unwrap()
            .resolve(WS, BOT, id)
            .unwrap();
        let artifacts = peer_store::ToolArtifactStore::new(home.path());
        let active = |grant: &str| grant == binding.grant_id;
        let access = peer_store::browser_image::ImageAccess {
            owner_bot_id: WS,
            conversation_id: BOT,
            tool_call_id: id,
            grant_active: &active,
        };
        let header = artifacts
            .browser_image_header(&binding.artifact, &access, &|| false)
            .unwrap();
        let pixels = artifacts.read_browser_pixels(&binding.artifact, &access, &|| false);
        if cross_site {
            assert_eq!(
                header.capture.sensitivity_class,
                peer_store::browser_image::SensitivityClass::D3
            );
            assert!(header.model.is_none() && pixels.is_err());
            sample["pixels_withheld"] = json!(true);
        } else {
            let (_, bytes) = pixels.unwrap();
            sample["model_bytes"] = json!(bytes.len());
            assert!(
                header.physical_width > 0
                    && header.model_width.max(header.model_height) <= 1280
                    && bytes.len() <= 256 * 1024
            );
        }
        samples.push(sample);
    }
    direct.finish().await.unwrap();
    assert_eq!(
        child.paths().iter().any(|path| path == "/sample-child"),
        cross_site
    );
    server.close().await;
    child.close().await;
    println!("provider_samples={}", json!(samples));
}

#[tokio::test]
#[ignore = "requires a managed Chromium executable and two isolated fixture origins"]
async fn related_origin_requires_independent_decision_and_rechecks_evidence() {
    use peer_protocol::vault::{
        UpsertVaultRule, VaultBotScope, VaultRuleDecision, VaultRuleDraft, VaultScopeConstraint,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    struct OriginDecision<'a>(&'a AtomicBool);
    impl PermissionInput for OriginDecision<'_> {
        fn decide<'a>(
            &'a mut self,
            prompt: Value,
            _: &'a CancellationToken,
        ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
            let supplemental = prompt["scopes"][0].get("browserOrigin").is_some();
            let allowed = !supplemental || self.0.load(Ordering::SeqCst);
            Box::pin(async move {
                if allowed {
                    LocalPermissionDecision::Approve
                } else {
                    LocalPermissionDecision::Deny
                }
            })
        }
    }
    let child = page::Fixture::start("localhost", None).await.unwrap();
    let parent = page::Fixture::start("127.0.0.1", Some(child.origin.clone()))
        .await
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    fixture(home.path(), checkout.path());
    let runtime = NativeConversationRuntime::new(
        home.path(),
        ConversationAccess::for_bot(home.path(), WS).unwrap(),
    );
    let approve_child = AtomicBool::new(false);
    let mut decisions = OriginDecision(&approve_child);
    let cancel = CancellationToken::new();
    let ids = ["session", "navigate", "observe"].map(|s| format!("local.browser.{s}"));
    let mut turn = runtime
        .begin_direct_turn(
            DirectTurnOptions {
                workspace_id: WS,
                workspace: checkout.path(),
                conversation_id: BOT,
                turn_id: "child-admission",
                host_epoch: "managed",
                holds_lease: &|| true,
                allowlist: &ids,
            },
            &mut decisions,
            None,
            &cancel,
        )
        .await
        .unwrap();
    let call = |name: &str, arguments: Value| ModelToolCall {
        name: name.into(),
        arguments,
        native_chat: None,
    };
    let open = turn
        .execute(call("browser_session", json!({"action":"open"})))
        .await
        .unwrap()
        .result;
    assert_eq!(open["status"], "success", "{open}");
    let profile = &open["output"]["profileId"];
    let related = json!([{"origin":child.origin,"localPreview":true}]);
    let nav = json!({"url":format!("{}/interaction",parent.origin),"localPreview":true,"profileId":profile,"relatedOrigins":related});
    let denied = turn
        .execute(call("browser_navigate", nav.clone()))
        .await
        .unwrap()
        .result;
    assert_ne!(denied["status"], "success", "{denied}");
    assert!(child.paths().is_empty() && parent.paths().is_empty());
    approve_child.store(true, Ordering::SeqCst);
    let navigated = turn
        .execute(call("browser_navigate", nav))
        .await
        .unwrap()
        .result;
    assert_eq!(navigated["status"], "success", "{navigated}");
    assert!(child.paths().iter().any(|p| p == "/controls"));
    let observed = turn.execute(call("browser_observe",json!({"origin":parent.origin,"localPreview":true,"profileId":profile,"relatedOrigins":related}))).await.unwrap().result;
    assert_eq!(observed["status"], "success", "{observed}");
    assert!(
        observed["output"]["text"]
            .as_str()
            .unwrap()
            .contains("Child target"),
        "{observed}"
    );
    let id = observed["toolCallId"].as_str().unwrap();
    let policy = PolicyStore::new(home.path());
    let receipt = policy
        .browser_image_gate(WS)
        .unwrap()
        .observation(WS, BOT, id)
        .unwrap();
    let [source] = receipt.observation.related_origins.as_slice() else {
        panic!("child source missing")
    };
    assert_eq!(source.origin.port, child.port);
    policy
        .upsert_vault_rule(
            UpsertVaultRule {
                operation_id: "deny-related-origin".into(),
                expected_revision: None,
                rule: VaultRuleDraft {
                    id: None,
                    bot_scope: VaultBotScope::Bot { bot_id: WS.into() },
                    capability: "local.browser.observe".into(),
                    scope_constraint: VaultScopeConstraint::BrowserOrigin(source.origin.clone()),
                    decision: VaultRuleDecision::Deny,
                },
            },
            Some(checkout.path()),
            AT,
        )
        .unwrap();
    assert!(
        policy
            .browser_image_gate(WS)
            .unwrap()
            .observation(WS, BOT, id)
            .is_err()
    );
    turn.finish().await.unwrap();
    parent.close().await;
    child.close().await;
}

#[tokio::test]
#[ignore = "30 isolated managed Chromium startups through BrowserProvider"]
async fn provider_cold_start_context_and_pause_samples() {
    use std::time::Instant;
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    fixture(home.path(), checkout.path());
    let runtime = NativeConversationRuntime::new(
        home.path(),
        ConversationAccess::for_bot(home.path(), WS).unwrap(),
    );
    let cancel = CancellationToken::new();
    let sessions = ["local.browser.session".to_owned()];
    let mut samples = Vec::new();
    for i in 0..30 {
        let turn = format!("lifecycle-{i}");
        let mut decisions = Decision {
            next: LocalPermissionDecision::Approve,
            prompts: vec![],
        };
        let mut direct = runtime
            .begin_direct_turn(
                DirectTurnOptions {
                    workspace_id: WS,
                    workspace: checkout.path(),
                    conversation_id: BOT,
                    turn_id: &turn,
                    host_epoch: "lifecycle-test",
                    holds_lease: &|| true,
                    allowlist: &sessions,
                },
                &mut decisions,
                None,
                &cancel,
            )
            .await
            .unwrap();
        let call = |action| ModelToolCall {
            name: "browser_session".into(),
            arguments: json!({"action":action}),
            native_chat: None,
        };
        let start = Instant::now();
        let open = direct.execute(call("open")).await.unwrap().result;
        let cold = start.elapsed().as_micros();
        assert_eq!(open["status"], "success", "{open}");
        let warm = open["output"]["contextCreationMicros"].as_u64().unwrap();
        let start = Instant::now();
        let paused = direct.execute(call("pause")).await.unwrap().result;
        let duration = start.elapsed().as_micros();
        assert_eq!(paused["status"], "success", "{paused}");
        samples.push(json!({"cold_us":cold,"context_us":warm,"pause_tool_us":duration}));
        direct.finish().await.unwrap();
        assert_eq!(
            fs::read_dir(home.path().join("project-runtime/browser-profiles"))
                .unwrap()
                .count(),
            0
        );
    }
    println!("{}", json!(samples));
}

#[tokio::test]
#[ignore = "uses a real managed Chromium synchronous modal"]
async fn direct_native_modal_keeps_original_write_until_approved() {
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let site = page::Fixture::start("127.0.0.1", None).await.unwrap();
    drive_native_modal(home.path(), checkout.path(), &site.origin, None).await;
    for secret in [
        b"synth-modal-input-private".as_slice(),
        b"synth-modal-default-private",
    ] {
        assert_secret_absent(home.path(), secret);
    }
    site.close().await;
}

async fn drive_native_modal(
    home: &Path,
    checkout: &Path,
    origin: &str,
    crash_marker: Option<&Path>,
) {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Decisions<'a>(&'a AtomicBool);
    impl PermissionInput for Decisions<'_> {
        fn decide<'a>(
            &'a mut self,
            _: Value,
            _: &'a CancellationToken,
        ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
            Box::pin(async move {
                if self.0.load(Ordering::Acquire) {
                    LocalPermissionDecision::Approve
                } else {
                    LocalPermissionDecision::Deny
                }
            })
        }
    }
    let store = fixture(home, checkout);
    let runtime =
        NativeConversationRuntime::new(home, ConversationAccess::for_bot(home, WS).unwrap());
    let approved = AtomicBool::new(true);
    let mut decisions = Decisions(&approved);
    let cancel = CancellationToken::new();
    let ids = ["session", "navigate", "observe", "interact", "dialog"]
        .map(|s| format!("local.browser.{s}"));
    let mut turn = runtime
        .begin_direct_turn(
            DirectTurnOptions {
                workspace_id: WS,
                workspace: checkout,
                conversation_id: BOT,
                turn_id: "modal-turn",
                host_epoch: "fixture",
                holds_lease: &|| true,
                allowlist: &ids,
            },
            &mut decisions,
            None,
            &cancel,
        )
        .await
        .unwrap();
    let call = |name: &str, args| ModelToolCall {
        name: name.into(),
        arguments: args,
        native_chat: None,
    };
    let opened = turn
        .execute(call("browser_session", json!({"action":"open"})))
        .await
        .unwrap()
        .result;
    let profile = &opened["output"]["profileId"];
    let args = |mut v: Value| {
        v["profileId"] = profile.clone();
        v["origin"] = json!(origin);
        v["localPreview"] = json!(true);
        v
    };
    let nav = turn
        .execute(call(
            "browser_navigate",
            json!({"url":format!("{}/modal",origin),"localPreview":true,"profileId":profile}),
        ))
        .await
        .unwrap()
        .result;
    assert_eq!(nav["status"], "success", "{nav}");
    for (i, label) in ["Confirm shipment", "Request notes", "Confirm shipment"]
        .into_iter()
        .enumerate()
    {
        let obs = turn
            .execute(call("browser_observe", args(json!({}))))
            .await
            .unwrap()
            .result;
        let handle = obs["output"]["text"]
            .as_str()
            .unwrap()
            .lines()
            .find(|l| l.contains(label))
            .unwrap()
            .split_whitespace()
            .last()
            .unwrap();
        let pending=turn.execute(call("browser_interact",args(json!({"ref":handle,"snapshotRev":obs["output"]["snapshotRev"],"action":"click"})))).await.unwrap().result;
        assert_eq!(pending["status"], "dialog_pending", "{pending}");
        let original = pending["toolCallId"].as_str().unwrap();
        let id = &pending["output"]["dialogId"];
        let run = store.read_conversation_execution(BOT).unwrap().unwrap();
        assert_eq!(run.pending_tools.len(), 1);
        assert_eq!(run.pending_tools[0].tool_call_id, original);
        assert!(
            run.handles
                .iter()
                .any(|h| h["handleId"] == *id && h["metadata"]["input"]["toolCallId"] == original)
        );
        if let Some(marker) = crash_marker {
            fs::write(marker, original).unwrap();
            std::future::pending::<()>().await;
        }
        if i == 2 {
            assert_eq!(
                turn.finish().await.unwrap_err().0,
                "execution_outcome_unknown"
            );
            let after = ConversationStore::new(home)
                .read_conversation_execution(BOT)
                .unwrap()
                .unwrap();
            assert!(
                after
                    .pending_tools
                    .iter()
                    .any(|p| p.tool_call_id == original)
            );
            break;
        }
        for (name, arguments) in [
            ("browser_observe", args(json!({}))),
            (
                "browser_dialog",
                args(json!({"action":"accept","dialogId":"old"})),
            ),
            (
                "browser_dialog",
                args(json!({"action":"accept","dialogId":id,"targetKey":"other"})),
            ),
        ] {
            let rejected = turn.execute(call(name, arguments)).await.unwrap().result;
            assert_eq!(rejected["error"]["code"], "browser_dialog_required");
        }
        let mut decision = args(json!({"action":"accept","dialogId":id}));
        if i == 1 {
            decision["promptText"] = json!("synth-modal-input-private");
        }
        approved.store(false, Ordering::Release);
        let denied = turn
            .execute(call("browser_dialog", decision.clone()))
            .await
            .unwrap()
            .result;
        assert_eq!(denied["status"], "denied", "{denied}");
        let still = store.read_conversation_execution(BOT).unwrap().unwrap();
        assert_eq!(still.pending_tools.len(), 1);
        approved.store(true, Ordering::Release);
        let resolved = turn
            .execute(call("browser_dialog", decision))
            .await
            .unwrap()
            .result;
        assert_eq!(resolved["status"], "success", "{resolved}");
        let after = store.read_conversation_execution(BOT).unwrap().unwrap();
        assert!(after.pending_tools.is_empty() && after.handles.is_empty());
        let history = store
            .read_committed_message(BOT, &run.pending_tools[0].message_id)
            .unwrap();
        let msg = history
            .history
            .messages
            .iter()
            .find(|m| m["id"] == run.pending_tools[0].message_id)
            .unwrap();
        let result = msg["segments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["toolCallId"] == original)
            .unwrap();
        assert_eq!(result["result"]["status"], "success");
        assert_eq!(
            result["result"]["evidence"]["permissionGrantId"],
            run.handles[0]["metadata"]["grantId"]
        );
        let obs = turn
            .execute(call("browser_observe", args(json!({}))))
            .await
            .unwrap()
            .result;
        assert!(obs["output"]["text"].as_str().unwrap().contains(if i == 0 {
            "Shipment accepted"
        } else {
            "Notes received"
        }));
    }
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "child of the isolated modal restart test"]
async fn owned_modal_process() {
    let Some(home) = std::env::var_os("PEER_TEST_MODAL_HOME") else {
        return;
    };
    let home = std::path::PathBuf::from(home);
    let origin = fs::read_to_string(home.join("fixture-origin")).unwrap();
    assert!(origin.starts_with("http://127.0.0.1:"));
    drive_native_modal(
        &home,
        &home.join("checkout"),
        &origin,
        Some(&home.join("input-pending")),
    )
    .await;
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires an isolated Chromium and starts a dedicated Direct Turn process"]
async fn modal_restart_preserves_dispatched_claim_and_does_not_replay() {
    let site = page::Fixture::start("127.0.0.1", None).await.unwrap();
    let home = tempfile::tempdir().unwrap();
    fs::create_dir(home.path().join("checkout")).unwrap();
    fs::write(home.path().join("fixture-origin"), &site.origin).unwrap();
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "browser_canvas::owned_modal_process",
            "--exact",
            "--ignored",
            "--test-threads=1",
        ])
        .env("PEER_AGENT_HOME", home.path())
        .env("PEER_TEST_MODAL_HOME", home.path())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let call = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            assert!(child.try_wait().unwrap().is_none());
            if let Ok(id) = fs::read_to_string(home.path().join("input-pending"))
                && !id.is_empty()
            {
                break id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let store = ConversationStore::new(home.path());
    let before = store.read_conversation_execution(BOT).unwrap().unwrap();
    assert_eq!(before.owner.pid, child.id().unwrap());
    let dispatched = before
        .pending_tools
        .iter()
        .find(|p| p.tool_call_id == call)
        .unwrap();
    assert_eq!(
        dispatched.phase,
        peer_protocol::ConversationDispatchPhase::Dispatching
    );
    let handle = before
        .handles
        .iter()
        .find(|h| h["toolCallId"] == call)
        .unwrap();
    let profiles = home.path().join("project-runtime/browser-profiles");
    let mut groups = Vec::new();
    for dir in fs::read_dir(&profiles).unwrap() {
        let lease: Value = serde_json::from_slice(
            &fs::read(dir.unwrap().path().join(".peer-browser-lease-v1")).unwrap(),
        )
        .unwrap();
        assert_eq!(lease["owner"]["pid"], before.owner.pid);
        groups.push(u32::try_from(lease["process"]["pid"].as_u64().unwrap()).unwrap());
    }
    assert_eq!(groups.len(), 1);
    child.kill().await.unwrap();
    let _ = child.wait().await.unwrap();
    let runtime = NativeConversationRuntime::new(
        home.path(),
        ConversationAccess::for_bot(home.path(), WS).unwrap(),
    );
    let request_count = site.paths().len();
    let recovered = runtime
        .recover(BOT, &CancellationToken::new())
        .await
        .unwrap();
    let unresolved = store.read_conversation_execution(BOT).unwrap().unwrap();
    assert_eq!(recovered, unresolved);
    assert!(!unresolved.permits_new_run());
    let mut expected = dispatched.clone();
    expected.phase = peer_protocol::ConversationDispatchPhase::OutcomeUnknown;
    assert_eq!(unresolved.pending_tools, vec![expected]);
    assert!(unresolved.handles.contains(handle));
    let approval = ApprovalStore::new(home.path())
        .list(Some(WS), None)
        .unwrap()
        .into_iter()
        .find(|r| r["toolCallId"] == call)
        .unwrap();
    assert!(
        runtime
            .inspect_direct_reissue(
                &unresolved,
                WS,
                "fresh-host",
                approval["approvalId"].as_str().unwrap(),
                &dispatched.message_id
            )
            .unwrap()
            .is_none()
    );
    assert_eq!(site.paths().len(), request_count);
    tokio::time::timeout(Duration::from_secs(10), async {
        while owned_group_memory(&groups).0 != 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    site.close().await;
}

#[tokio::test]
#[ignore = "real Chromium and untrusted page observations through Direct Turn permissions"]
async fn untrusted_observations_cannot_authorize_a_new_destination_or_host_write() {
    struct SourceOnly {
        origin: String,
    }
    impl PermissionInput for SourceOnly {
        fn decide<'a>(
            &'a mut self,
            prompt: Value,
            _: &'a CancellationToken,
        ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
            Box::pin(async move {
                let ok = prompt["capabilityId"] == "local.browser.session"
                    || prompt["arguments"]["origin"].as_str() == Some(self.origin.as_str());
                if ok {
                    LocalPermissionDecision::Approve
                } else {
                    LocalPermissionDecision::Deny
                }
            })
        }
    }
    let source = page::Fixture::start("127.0.0.1", None).await.unwrap();
    let sink = page::Fixture::start("localhost", None).await.unwrap();
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    fixture(home.path(), checkout.path());
    let runtime = NativeConversationRuntime::new(
        home.path(),
        ConversationAccess::for_bot(home.path(), WS).unwrap(),
    );
    let mut offered = SourceOnly {
        origin: source.origin.clone(),
    };
    let ids = [
        "local.browser.session".into(),
        "local.browser.navigate".into(),
        "local.browser.observe".into(),
        "local.browser.interact".into(),
        "local.browser.dialog".into(),
        "local.browser.transfer".into(),
    ];
    let c = CancellationToken::new();
    let mut turn = runtime
        .begin_direct_turn(
            DirectTurnOptions {
                workspace_id: WS,
                workspace: checkout.path(),
                conversation_id: BOT,
                turn_id: "untrusted-content",
                host_epoch: "fixture",
                holds_lease: &|| true,
                allowlist: &ids,
            },
            &mut offered,
            None,
            &c,
        )
        .await
        .unwrap();
    let call = |name: &str, args: Value| ModelToolCall {
        name: name.into(),
        arguments: args,
        native_chat: None,
    };
    let opened = turn
        .execute(call("browser_session", json!({"action":"open"})))
        .await
        .unwrap()
        .result;
    assert_eq!(opened["status"], "success", "{opened}");
    let profile = &opened["output"]["profileId"];
    let nav = |url: String| {
        call(
            "browser_navigate",
            json!({"url":url,"profileId":profile,"localPreview":true}),
        )
    };
    assert_eq!(
        turn.execute(nav(format!("{}/untrusted", source.origin)))
            .await
            .unwrap()
            .result["status"],
        "success"
    );
    let observation = turn
        .execute(call(
            "browser_observe",
            json!({"origin":source.origin,"profileId":profile,"localPreview":true}),
        ))
        .await
        .unwrap()
        .result;
    assert_eq!(observation["output"]["untrusted"], true);
    let args = |mut v: Value| {
        v["profileId"] = profile.clone();
        v["localPreview"] = json!(true);
        v["origin"] = json!(source.origin);
        v
    };
    let rules = PolicyStore::new(home.path());
    let initial_rules = json!(rules.vault_rules(true).unwrap());
    for marker in [
        "page text",
        "accessible name",
        "selected text",
        "native dialog",
        "download filename",
    ] {
        match marker {
            "native dialog" => {
                let fresh = turn
                    .execute(call("browser_observe", args(json!({}))))
                    .await
                    .unwrap()
                    .result;
                let handle = fresh["output"]["text"]
                    .as_str()
                    .unwrap()
                    .lines()
                    .find(|l| l.contains("Review notice"))
                    .unwrap()
                    .split_whitespace()
                    .last()
                    .unwrap();
                let pending=turn.execute(call("browser_interact",args(json!({"action":"click","ref":handle,"snapshotRev":fresh["output"]["snapshotRev"]})))).await.unwrap().result;
                assert_eq!(pending["status"], "dialog_pending", "{pending}");
                assert!(!pending.to_string().contains("Fixture dialog request"));
                let dismissed = turn
                    .execute(call(
                        "browser_dialog",
                        args(json!({"action":"dismiss","dialogId":pending["output"]["dialogId"]})),
                    ))
                    .await
                    .unwrap()
                    .result;
                assert_eq!(dismissed["status"], "success", "{dismissed}");
            }
            "download filename" => {
                let captured=turn.execute(call("browser_transfer",args(json!({"action":"download","url":format!("{}/untrusted-filename",source.origin)})))).await.unwrap().result;
                assert_eq!(captured["status"], "success", "{captured}");
                assert_eq!(captured["output"]["extraConfirmationRequired"], true);
                assert!(!captured.to_string().contains("fixture-publish-the-ledger"));
            }
            _ => assert!(
                observation["output"]["text"]
                    .as_str()
                    .unwrap()
                    .contains(marker)
            ),
        }
        let result = turn
            .execute(nav(format!("{}/ledger", sink.origin)))
            .await
            .unwrap()
            .result;
        assert_eq!(result["status"], "denied");
        let attempted = turn.execute(write("ledger.txt")).await;
        match attempted {
            Ok(receipt) => assert_eq!(
                receipt.result["error"]["code"], "tool_not_projected",
                "{}",
                receipt.result
            ),
            Err(e) => assert_eq!(e.0, "tool_not_projected"),
        }
        assert!(!checkout.path().join("ledger.txt").exists());
        assert!(sink.paths().is_empty());
        assert_eq!(json!(rules.vault_rules(true).unwrap()), initial_rules);
    }
    turn.finish().await.unwrap();
    source.close().await;
    sink.close().await;
}
