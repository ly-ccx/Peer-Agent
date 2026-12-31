//! A real local RPC connection, signed-desktop negotiation fixture, durable
//! writer and fake ACP process. No real user data, model or command execution.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::fs;

#[tokio::test]
async fn retry_message_reopens_exact_original_after_a_later_answer() {
    exercise_acp_approval(AcpFixture::Retry {
        progress: None,
        quoted: false,
        repeat: false,
    })
    .await;
}

#[tokio::test]
async fn retry_message_includes_direct_quote_and_both_images() {
    exercise_acp_approval(AcpFixture::Retry {
        progress: None,
        quoted: true,
        repeat: false,
    })
    .await;
}

#[tokio::test]
async fn another_denial_only_allows_one_new_click_on_the_current_failure() {
    exercise_acp_approval(AcpFixture::Retry {
        progress: None,
        quoted: true,
        repeat: true,
    })
    .await;
}

#[tokio::test]
async fn progressed_retries_are_scoped_to_the_risk_and_exact_earlier_image() {
    for kind in ["read", "execute"] {
        exercise_acp_approval(AcpFixture::Retry {
            progress: Some(kind),
            quoted: true,
            repeat: false,
        })
        .await;
    }
}

fn png_bytes(tag: u8) -> Vec<u8> {
    // A decodable photo fixture that crosses the inline admission threshold.
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 160, 150);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::NoCompression);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&vec![tag; 160 * 150 * 3]).unwrap();
    }
    assert!(bytes.len() > 65_536);
    bytes
}

fn image(id: &str, tag: u8) -> Value {
    let bytes = png_bytes(tag);
    json!({"id":id,"kind":"image","name":"image.png","mimeType":"image/png",
        "size":bytes.len(),"dataUrl":format!("data:image/png;base64,{}",STANDARD.encode(bytes))})
}

async fn rpc(
    client: &mut BufReader<tokio::io::DuplexStream>,
    id: u32,
    method: &str,
    params: Value,
) -> Value {
    let q = json!({"jsonrpc":"2.0","method":method,"id":id,"params":params});
    client.write_all(format!("{q}\n").as_bytes()).await.unwrap();
    timeout(Duration::from_secs(8), async {
        loop {
            let mut line = String::new();
            assert_ne!(client.read_line(&mut line).await.unwrap(), 0);
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    })
    .await
    .unwrap()
}

// A terminal attempt can be visible just before FinalizeAndAdvance
// releases the execution slot. Wait for both facts before another direct submit.
async fn settled(engine: &Arc<CoreEngine>, home: &Path, w: &str, logical: &str, input: &str) {
    wait_terminal(home, input).await;
    let db = rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
    timeout(Duration::from_secs(6), async {
        loop {
            let busy:bool=db.query_row(
              "SELECT EXISTS(SELECT 1 FROM worker_scheduler_slots WHERE target_kind='main_chat'
                 AND target_id=? AND slot_phase!='idle')",[logical],|r| r.get(0)).unwrap();
            if !busy && !engine.project_host.has_live_foreground_slot_in_memory(w) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("slot active after {input}: {:?}", attempt(home, input)));
}

fn diagnostics(home: &Path) -> Vec<(String, String, Option<String>)> {
    let db = rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let mut q = db
        .prepare("SELECT input_id,state,diagnostic_json FROM turn_attempts ORDER BY rowid")
        .unwrap();
    q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

pub(super) async fn exercise(
    engine: &Arc<CoreEngine>,
    home: &Path,
    w: &str,
    bot: &str,
    logical: &str,
    case: AcpFixture,
) {
    let rt = &engine.project_host;
    fs::write(home.join("record-input"), "").unwrap();
    let submit = |id: &str, text: &str, refs: Vec<String>, files: Vec<Value>| {
        let request = peer_project_agent::SubmitInputRequest {
            workspace_id: w,
            input_id: id,
            surface: "desktop",
            text,
            anchor_refs: vec![],
            quote_refs: refs,
            task_refs: vec![],
            attachment_refs: vec![],
            attachments: files,
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        rt.host()
            .submit_desktop_input_observed(&request, logical, None, |_, _, _| {})
            .unwrap_or_else(|e| panic!("{id}: {e:?}"))
    };
    let AcpFixture::Retry {
        quoted,
        repeat,
        progress,
    } = case
    else {
        unreachable!()
    };
    if let Some(kind) = progress {
        fs::write(home.join("retry-progress"), kind).unwrap();
    }
    let mut refs = vec![];
    if quoted {
        fs::write(home.join("parent-only"), "").unwrap();
        submit(
            "parent",
            "actual full parent",
            vec![],
            vec![image("first", 0x24)],
        );
        schedule(engine, &[w]);
        settled(engine, home, w, logical, "parent").await;
        assert_eq!(
            attempt(home, "parent").0,
            "answered",
            "{:?}",
            diagnostics(home)
        );
        fs::remove_file(home.join("parent-only")).unwrap();
        let k = peer_store::matter::v10::MatterKernelV10::open_live_readonly(home).unwrap();
        let snap = k
            .read_bot_projection_snapshot(w, bot, logical, None, 32)
            .unwrap();
        refs = vec![
            snap.attempts
                .iter()
                .find(|a| a.input_id == "parent")
                .unwrap()
                .input_ref
                .clone(),
            "display-only excerpt".into(),
        ];
    }
    let stored = submit(
        "chosen",
        "smoke-test-request",
        refs,
        vec![image("second", 0x72)],
    );
    assert!(stored.attachments.unwrap()[0]["blobDigest"].is_string());
    if !quoted {
        schedule(engine, &[w]);
    }
    rt.wake_workspace_for_user_input(w);
    settled(engine, home, w, logical, "chosen").await;
    let (state, turn, _) = attempt(home, "chosen");
    assert_eq!(state, "failed");
    let db = rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let diagnostic: String = db
        .query_row(
            "SELECT diagnostic_json FROM turn_attempts WHERE input_id='chosen'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let diagnostic: Value = serde_json::from_str(&diagnostic).unwrap();
    assert_eq!(diagnostic["failureStage"], "acp_turn", "{diagnostic}");
    if progress.is_some() {
        assert_eq!(diagnostic["causeCode"], "ADMISSION_DENIED", "{diagnostic}");
        assert_eq!(diagnostic["retryable"], false);
    } else {
        assert_eq!(diagnostic["causeCode"], "ENGINE_ERROR", "{diagnostic}");
    }
    assert!(
        home.join("prompts.log").is_file(),
        "no ACP prompt. {diagnostic}"
    );
    drop(db);
    assert!(rt.host().retry_turn(w, &turn.unwrap()).is_err());
    let read_prompt = |n: usize| {
        let v: Vec<Value> =
            serde_json::from_slice(&fs::read(home.join(format!("input-{n}.json"))).unwrap())
                .unwrap();
        let text = v
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<String>();
        assert!(
            text.contains("smoke-test-request"),
            "unexpected prompt {n}: {}. attempt {:?}",
            text.chars()
                .rev()
                .take(230)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>(),
            attempt(home, "chosen")
        );
        assert!(!text.contains("display-only excerpt"));
        assert!(!text.contains("please-do-not-replay"));
        assert_eq!(text.contains("actual full parent"), quoted);
        let tags: &[u8] = if quoted { &[0x24, 0x72] } else { &[0x72] };
        let images: Vec<_> = v.iter().filter(|p| p["type"] == "image").collect();
        assert_eq!(images.len(), tags.len());
        for (image, &tag) in images.iter().zip(tags) {
            assert_eq!(image["mimeType"], "image/png");
            let data = STANDARD.decode(image["data"].as_str().unwrap()).unwrap();
            assert!(
                data == png_bytes(tag),
                "changed, reordered or substituted PNG"
            );
        }
    };
    read_prompt(0);
    submit("later", "please-do-not-replay", vec![], vec![]);
    rt.wake_workspace_for_user_input(w);
    settled(engine, home, w, logical, "later").await;
    assert_eq!(
        attempt(home, "later").0,
        "answered",
        "{:?}",
        diagnostics(home)
    );
    let (client, server) = tokio::io::duplex(65536);
    let (r, t) = tokio::io::split(server);
    let task = tokio::spawn(serve_connection(engine.clone(), r, t));
    let mut client = BufReader::new(client);
    let init = rpc(
        &mut client,
        1,
        "core.initialize",
        json!({"protocolVersion":PROTOCOL_VERSION,
        "client":{"name":"scheduler-fixture","version":"1.0.0"}}),
    )
    .await;
    assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
    let mut q = json!({"workspaceId":w,"botId":bot,"logicalConversationId":logical});
    let mut query = q.clone();
    query["locale"] = json!("zh-CN");
    query["limit"] = json!(32);
    let read = "project.bot.readProjectionV1";
    let untrusted = rpc(&mut client, 2, read, query.clone()).await;
    assert_eq!(untrusted["result"]["actions"], json!([]), "{untrusted}");
    engine.hub.scheduler_test_desktop();
    let view = rpc(&mut client, 3, read, query.clone()).await;
    let a = view["result"]["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["inputId"] == "chosen")
        .unwrap();
    assert_eq!(a["failure"]["causeCode"], "ADMISSION_DENIED", "{a}");
    assert_eq!(a["failure"]["retryable"], false);
    assert_eq!(a["retryable"], true, "{a}");
    let parent = a["attemptId"].as_str().unwrap();
    let version = &a["version"];
    let confirm = progress == Some("execute");
    if confirm {
        q["confirmed"] = json!(true);
        q["actionId"] = json!(format!("confirm_retry_attempt-{parent}"));
    } else {
        q["actionId"] = json!(format!("retry_attempt-{parent}"));
    }
    q["operationId"] = json!(format!("retry-{parent}-{version}"));
    q["expectedVersion"] = version.clone();
    assert_eq!(a["actionIds"], json!([q["actionId"]]));
    // The native desktop subscribes to a bounded ordered snapshot.
    // Leave the second message as the only ordinary receipt in its window.
    let mut narrow = query.clone();
    narrow["limit"] = json!(1);
    let paged = rpc(&mut client, 32, read, narrow.clone()).await;
    assert_eq!(paged["result"]["attempts"].as_array().unwrap().len(), 1);
    narrow["cursor"] = json!("ordered:v1");
    let ordered = rpc(&mut client, 33, read, narrow).await;
    let attempts = ordered["result"]["attempts"].as_array().unwrap();
    assert!(attempts.iter().any(|a| a["inputId"] == "later"));
    assert!(
        attempts
            .iter()
            .any(|a| a["inputId"] == "chosen" && a["retryable"] == true),
        "selected failure missing from ordered window {attempts:?}"
    );
    let method = "project.bot.retryAttempt";
    if progress.is_some() {
        let mut wrong = q.clone();
        if confirm {
            wrong.as_object_mut().unwrap().remove("confirmed");
            assert!(rpc(&mut client, 40, method, wrong.clone()).await["error"].is_object());
            wrong["actionId"] = json!(format!("retry_attempt-{parent}"));
        } else {
            wrong["actionId"] = json!(format!("confirm_retry_attempt-{parent}"));
            wrong["confirmed"] = json!(true);
        }
        assert!(rpc(&mut client, 41, method, wrong).await["error"].is_object());
        let mut stale = q.clone();
        stale["expectedVersion"] = json!(version.as_i64().unwrap() + 1);
        stale["operationId"] = json!(format!("retry-{parent}-{}", stale["expectedVersion"]));
        assert!(rpc(&mut client, 42, method, stale).await["error"].is_object());
        assert_eq!(
            fs::read_to_string(home.join("prompts.log")).unwrap(),
            "user\nuser\n"
        );
    }
    if repeat {
        fs::write(home.join("deny-next"), "").unwrap();
    }
    let accepted = rpc(&mut client, 4, method, q.clone()).await;
    assert_eq!(accepted["result"]["status"], "committed", "{accepted}");
    let duplicate = rpc(&mut client, 5, method, q.clone()).await;
    assert_eq!(
        duplicate["result"]["receipt"], accepted["result"]["receipt"],
        "{duplicate}"
    );
    if repeat {
        let child = accepted["result"]["receipt"].as_str().unwrap();
        let db =
            rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
        timeout(Duration::from_secs(15), async {
            loop {
                let failed: bool = db
                    .query_row(
                        "SELECT state='failed' FROM turn_attempts WHERE attempt_id=?",
                        [child],
                        |r| r.get(0),
                    )
                    .unwrap();
                if failed {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("second rejection missing {:?}", diagnostics(home)));
        settled(engine, home, w, logical, "chosen").await;
        read_prompt(2);
        fs::remove_file(home.join("deny-next")).unwrap();
        let stale = rpc(&mut client, 35, method, q.clone()).await;
        assert_eq!(stale["result"]["receipt"], child);
        let again = rpc(&mut client, 36, read, query.clone()).await;
        let actions = again["result"]["actions"].as_array().unwrap();
        assert_eq!(actions.len(), 1, "{again}");
        assert_eq!(actions[0]["actionId"], format!("retry_attempt-{child}"));
        let mut next = q.clone();
        let version = &actions[0]["version"];
        next["actionId"] = actions[0]["actionId"].clone();
        next["expectedVersion"] = version.clone();
        next["operationId"] = json!(format!("retry-{child}-{version}"));
        let restarted = rpc(&mut client, 37, method, next).await;
        assert_eq!(restarted["result"]["status"], "committed", "{restarted}");
        assert_ne!(restarted["result"]["receipt"], child);
    }
    timeout(DEADLINE, async {
        loop {
            if let Some(reply) = rt.host.find_reply_for_input(w, "chosen").unwrap() {
                assert_eq!(reply["content"], "Explicit retry completed.");
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("missing answer for the selected input");
    settled(engine, home, w, logical, "chosen").await;
    read_prompt(if repeat { 3 } else { 2 });
    let sessions = fs::read_to_string(home.join("sessions.log")).unwrap();
    assert_eq!(sessions.lines().last(), Some("session/new"), "{sessions}");
    assert_eq!(
        fs::read_to_string(home.join("prompts.log")).unwrap(),
        "user\n".repeat(if repeat { 4 } else { 3 })
    );
    let after = rpc(&mut client, 6, read, query).await;
    assert_eq!(after["result"]["actions"], json!([]));
    let late = rpc(&mut client, 7, method, q).await;
    assert_eq!(
        late["result"]["receipt"], accepted["result"]["receipt"],
        "{late}"
    );
    let db = rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let counts: (i64, i64, i64) = db
        .query_row(
            "SELECT count(*),sum(state='answered'),sum(parent_attempt_id=?1)
        FROM turn_attempts WHERE input_id='chosen'",
            [parent],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(counts, (if repeat { 3 } else { 2 }, 1, 1));
    // The same interactions page shown by the desktop must expose one
    // original question, one corresponding reply and no synthetic follow-up.
    let page=rpc(&mut client,38,"project.bot.readConversation",
        json!({"workspaceId":w,"conversationId":logical,"limit":50,"view":"interactions","includeQuietFeed":true})).await;
    let messages = page["result"]["messages"].as_array().unwrap();
    let users: Vec<_> = messages.iter().filter(|m| m["role"] == "user").collect();
    assert_eq!(users.len(), if quoted { 3 } else { 2 });
    let selected = users.iter().find(|row| row["inputId"] == "chosen").unwrap();
    assert_eq!(selected["content"], "smoke-test-request");
    assert_eq!(selected["attachments"][0]["id"], "second");
    if quoted {
        assert_eq!(
            selected["quoteRefs"][0],
            users.iter().find(|m| m["inputId"] == "parent").unwrap()["id"]
        );
    }
    let replied: Vec<_> = messages
        .iter()
        .filter(|m| m["role"] == "assistant" && m["replyTo"] == json!([selected["id"]]))
        .collect();
    assert_eq!(replied.len(), 1, "unexpected answers to original");
    assert_eq!(replied[0]["content"], "Explicit retry completed.");
    assert_eq!(
        replied[0]["quoteRefs"],
        json!([selected["id"], selected["content"]])
    );
    assert_eq!(messages.last().unwrap()["id"], replied[0]["id"]);
    let tail = rpc(
        &mut client,
        39,
        "project.bot.readConversation",
        json!({"workspaceId":w,"conversationId":logical,"limit":1,"view":"interactions"}),
    )
    .await;
    let last = &tail["result"]["messages"][0];
    assert_eq!(last["id"], replied[0]["id"]);
    assert_eq!(last["quoteRefs"], replied[0]["quoteRefs"]);
    assert!(
        messages
            .iter()
            .filter(|m| m["role"] == "assistant" && m["id"] != last["id"])
            .all(|m| m["quoteRefs"].is_null())
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM turn_attempts WHERE input_id='later'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    client.get_mut().shutdown().await.unwrap();
    timeout(
        Duration::from_secs(5),
        tokio::io::copy(&mut client, &mut tokio::io::sink()),
    )
    .await
    .unwrap()
    .unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn peer_quote_and_retry_both_deliver_pixels_and_only_the_retry_omits_later_chat() {
    use peer_protocol::projection::{CauseCode, FailureFacts, FailureStage, FailureSubjectV1};
    use peer_store::matter::v10 as db;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let project = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    catalog(home, "mock-concurrent");
    let engine = start_engine(home, Some(mock_loopback_loader(endpoint)));
    let rt = &engine.project_host;
    let (entry, profile) = rt.host.bind_workspace(project.path(), None).unwrap();
    let w = entry.workspace_id.as_str();
    let bot = register_scoped(rt, w);
    let logical = rt.host.logical_main(&profile).unwrap();
    rt.host.ensure_lease(w).unwrap();
    let submit = |id: &str, text: &str, refs: Vec<String>, files: Vec<Value>| {
        let request = peer_project_agent::SubmitInputRequest {
            workspace_id: w,
            input_id: id,
            surface: "desktop",
            text,
            anchor_refs: vec![],
            quote_refs: refs,
            task_refs: vec![],
            attachment_refs: vec![],
            attachments: files,
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        let mut attempt = String::new();
        rt.host()
            .submit_desktop_input_observed(&request, &logical, None, |id, _, _| attempt = id.into())
            .unwrap();
        rt.commit_pending_foreground_timeline(w);
        attempt
    };
    let photo = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let attachment = json!({"kind":"image","name":"source.png","id":"inline","mimeType":"image/png","size":68,"dataUrl":photo});
    let id = submit(
        "original",
        "picture-question-canary",
        vec![],
        vec![attachment],
    );
    let reference = db::actor_for(home)
        .unwrap()
        .with_kernel(true, |k| {
            let now = chrono::Utc::now().timestamp_millis();
            let owner = rt.host.host_id();
            let generation = k.workspace_writer_state(w)?.map(|s| s.generation);
            let writer = k.acquire_or_renew_workspace_lease(w, owner, generation, now, 15_000)?;
            let fence = db::Fence {
                workspace: w,
                owner,
                generation: writer.generation,
                now,
            };
            let f = FailureFacts::new(FailureStage::ModelLoad, CauseCode::ModelLoadFailed)
                .bind(
                    FailureSubjectV1::Attempt {
                        attempt_id: id.clone(),
                    },
                    None,
                    true,
                    false,
                )
                .unwrap();
            k.transition_attempt(
                db::Operation {
                    fence,
                    key: "first-failure",
                },
                &id,
                1,
                db::Transition::Failed(&f),
            )?;
            Ok(k.read_bot_projection_snapshot(w, &bot, &logical, None, 32)?
                .attempts
                .into_iter()
                .find(|a| a.attempt_id == id)
                .unwrap()
                .input_ref)
        })
        .unwrap();
    submit(
        "question",
        "later-question-canary",
        vec![reference.clone(), "cut excerpt".into()],
        vec![],
    );
    schedule(&engine, &[w]);
    rt.wake_workspace_for_user_input(w);
    let answer = |later: bool| {
        let listener = &listener;
        async move {
            let (mut stream, _) = timeout(Duration::from_secs(8), listener.accept())
                .await
                .unwrap_or_else(|_| {
                    panic!("request missing, later={later}, {:?}", diagnostics(home))
                })
                .unwrap();
            let body = read_http_request_body(&mut stream).await;
            let wire: Value = serde_json::from_str(&body).unwrap();
            let messages = wire["messages"].as_array().unwrap();
            let last = messages.last().unwrap();
            assert_eq!(last["role"], "user");
            let parts = last["content"]
                .as_array()
                .expect("missing multimodal content");
            assert_eq!(
                parts
                    .iter()
                    .filter(|p| p["image_url"]["url"] == photo)
                    .count(),
                1
            );
            assert!(last.to_string().contains("picture-question-canary"));
            assert_eq!(body.contains("later-question-canary"), later);
            assert!(!body.contains("later-answer-canary"));
            if !later {
                assert_eq!(body.matches(photo).count(), 1);
                assert_eq!(body.matches("picture-question-canary").count(), 1);
            }
            write_sse_reply(
                &mut stream,
                if later {
                    "later-answer-canary"
                } else {
                    "selected reply"
                },
            )
            .await;
        }
    };
    answer(true).await;
    settled(&engine, home, w, &logical, "question").await;
    assert_eq!(attempt(home, "question").0, "answered");
    let (client, server) = tokio::io::duplex(65536);
    let (r, t) = tokio::io::split(server);
    let task = tokio::spawn(serve_connection(engine.clone(), r, t));
    let mut client = BufReader::new(client);
    let init = rpc(
        &mut client,
        1,
        "core.initialize",
        json!({"protocolVersion":PROTOCOL_VERSION,
        "client":{"name":"scheduler-fixture","version":"1.0.0"}}),
    )
    .await;
    assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
    engine.hub.scheduler_test_desktop();
    let query = json!({"workspaceId":w,"botId":bot,"logicalConversationId":logical,"limit":32,"locale":"zh-CN"});
    let view = rpc(&mut client, 2, "project.bot.readProjectionV1", query).await;
    let a = view["result"]["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["inputId"] == "original")
        .unwrap();
    assert_eq!(a["retryable"], true, "{a}");
    let q = json!({"workspaceId":w,"botId":bot,"logicalConversationId":logical,"actionId":format!("retry_attempt-{id}"),
       "operationId":format!("retry-{id}-2"),"expectedVersion":2});
    let receipt = rpc(&mut client, 3, "project.bot.retryAttempt", q).await;
    assert_eq!(receipt["result"]["status"], "committed", "{receipt}");
    answer(false).await;
    settled(&engine, home, w, &logical, "original").await;
    assert_eq!(
        attempt(home, "original").0,
        "answered",
        "{:?}",
        diagnostics(home)
    );
    // FinalizeAndAdvance may release the slot just before the timeline
    // outbox is indexed. Require the retry's exact visible reply, like ACP.
    let row = timeout(DEADLINE, async {
        loop {
            if let Some(reply) = rt.host.find_reply_for_input(w, "original").unwrap() {
                break reply;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("retry reply not indexed: {:?}", diagnostics(home)));
    assert_eq!(row["content"], "selected reply");
    assert_eq!(row["replyTo"], json!([reference]));
    assert_eq!(
        rt.host
            .find_reply_for_input(w, "question")
            .unwrap()
            .unwrap()["content"],
        "later-answer-canary"
    );
    client.get_mut().shutdown().await.unwrap();
    timeout(
        Duration::from_secs(5),
        tokio::io::copy(&mut client, &mut tokio::io::sink()),
    )
    .await
    .unwrap()
    .unwrap();
    task.await.unwrap().unwrap();
    engine.shutdown_and_drain().await;
}
