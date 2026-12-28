use super::*;
use peer_desktop_nsh::{rpc::DeliveryReceiptState, state::AppCommand};
use serde_json::Value;
use std::sync::Arc;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::{Duration, sleep, timeout},
};

// The model fixture can finish only after the checks on the live turn.
// Neither the queue nor its receipt is provided by the fixture.
static FINISH_BUSY: tokio::sync::Notify = tokio::sync::Notify::const_new();

async fn serve(socket: TcpStream, requests: tokio::sync::mpsc::UnboundedSender<Value>) {
    let mut stream = BufReader::new(socket);
    let mut len = 0;
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).await.unwrap() == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
            len = n.trim().parse().unwrap()
        }
    }
    let mut buf = vec![0; len];
    stream.read_exact(&mut buf).await.unwrap();
    let body: Value = serde_json::from_slice(&buf).unwrap();
    let last = body["messages"]
        .as_array()
        .and_then(|a| a.last())
        .cloned()
        .unwrap_or_default()
        .to_string();

    if let Some(matter) = body["messages"].as_array().and_then(|messages| {
        messages.iter().rev().find_map(|m| {
            let context = m["content"]
                .as_str()?
                .split_once("<matter-data>")?
                .1
                .split_once("</matter-data>")?
                .0;
            Some(serde_json::from_str::<Value>(context).ok()?["matter"].clone())
        })
    }) && body["messages"].to_string().contains("dispatch-r14")
        && !body["messages"].to_string().contains("start-r14")
    {
        let args = json!({"matterId":matter["target"]["matterId"],"operationId":"start-r14","expectedRevision":matter["revision"],"run":{"deliveryContract":"conditional_fix","executionMode":"write","instruction":"check-r14-worker","isolation":"none","requireIndependentVerifier":true,"runtimeSpec":{"instanceId":"peer-builtin","model":"fixture-model"}}});
        let first = json!({"id":"chatcmpl-tool","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"start-r14","type":"function","function":{"name":"matter_start_run","arguments":args.to_string()}}]},"finish_reason":null}]});
        let end = json!({"id":"chatcmpl-tool","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":20,"completion_tokens":10,"total_tokens":30}});
        stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {first}\n\ndata: {end}\n\ndata: [DONE]\n\n").as_bytes()).await.unwrap();
        return;
    }
    if body["messages"].to_string().contains("check-r14-worker") {
        sleep(Duration::from_secs(4)).await;
    }
    let _ = requests.send(body);
    if last.contains("fixture-reject-image") {
        stream.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{\"error\":{\"message\":\"Unsupported image input\"}}").await.unwrap();
        return;
    }
    if last.contains("fixture-fail") {
        stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{\"error\":{\"message\":\"denied\"}}").await.unwrap();
        return;
    }
    stream
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    for part in ["fixture-stream", "-done"] {
        let event = json!({"id":"chatcmpl-1","choices":[{"index":0,"delta":{"role":"assistant","content":part},"finish_reason":null}]});
        stream
            .write_all(format!("data: {event}\n\n").as_bytes())
            .await
            .unwrap();
        if part == "fixture-stream" && last.contains("fixture-busy-744") {
            timeout(Duration::from_secs(35), FINISH_BUSY.notified())
                .await
                .expect("busy turn released");
        }
        sleep(Duration::from_millis(400)).await;
    }
    let event = json!({"id":"chatcmpl-1","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":16,"completion_tokens":8,"total_tokens":24,"cache_read_input_tokens":if last.contains("fixture-hello"){6}else{0}}});
    let _ = stream
        .write_all(format!("data: {event}\n\ndata: [DONE]\n\n").as_bytes())
        .await;
}

#[test]
fn daemon_send_and_reconcile() {
    daemon(false, false, false)
}
#[test]
fn project_image_failure_and_followup() {
    daemon(true, false, false)
}
#[test]
fn foreground_unknown_requires_confirmation_before_queue_resumes() {
    daemon(true, true, false)
}
#[test]
fn working_matter_after_65_archives_updates_without_navigation() {
    daemon(true, false, false)
}
#[test]
fn proof744_busy_controls_reach_real_tray() {
    daemon(false, false, true)
}

fn daemon(project: bool, unlock: bool, busy: bool) {
    let working = std::thread::current().name().is_some_and(|name| {
        name.ends_with("working_matter_after_65_archives_updates_without_navigation")
    });
    let Some(bin) = locate_peer_native_binary() else {
        eprintln!("requires built peer-native");
        return;
    };
    if std::env::var_os("NSH_SEND_FIXTURE").is_none() {
        let home = TempDir::new().unwrap();
        fs::write(
            home.path().join("settings.json"),
            r#"{"updateAutoCheck":false}"#,
        )
        .unwrap();
        let addr = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                if busy {
                    "desktop_send::proof744_busy_controls_reach_real_tray"
                } else if working {
                    "desktop_send::working_matter_after_65_archives_updates_without_navigation"
                } else if unlock {
                    "desktop_send::foreground_unknown_requires_confirmation_before_queue_resumes"
                } else if project {
                    "desktop_send::project_image_failure_and_followup"
                } else {
                    "desktop_send::daemon_send_and_reconcile"
                },
                "--nocapture",
            ])
            .env("NSH_SEND_FIXTURE", "1")
            .env("PEER_CORE_BINARY_PATH", bin)
            .env("PEER_MODEL_ID", "fixture-model")
            .env("PEER_MODEL_API_KEY", "isolated-fixture")
            .env("PEER_MODEL_BASE_URL", format!("http://{addr}/v1"))
            .env("NSH_BIND", addr.to_string())
            .env("HOME", home.path())
            .env("PEER_HOME", home.path())
            .env("PEER_AGENT_HOME", home.path())
            .env("PEER_DATA_HOME", home.path())
            .env_remove("PEER_NSH_TRANSPORT")
            .env_remove("PEER_NSH_OFFLINE")
            .env("NO_PROXY", "*")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let bridge = RuntimeBridge::global();

    if unlock {
        rt.block_on(seed_unknown(bin));
    } else if project {
        rt.block_on(async {
            let home=PathBuf::from(std::env::var_os("PEER_AGENT_HOME").unwrap());
            let cfg=LocalCoreClientConfig::new(&home).with_transport(TransportMode::Stdio).with_binary_path(bin).with_client_info("peer-desktop",env!("CARGO_PKG_VERSION"));
            let rpc=PeerRpcClient::connect(cfg).await.unwrap();
            rpc.activate_bot_host().await.unwrap();
            let ws=rpc.create_managed_bot("大皮").await.unwrap().workspace_id;
            if working {
                for i in 0..65{
                    let old=rpc.inner().request("project.matter.create",json!({"workspaceId":ws,"operationId":format!("create-{i}"),"brief":{"title":format!("History {i}"),"goal":"Review","doneMeans":"Report"}})).await.unwrap();
                    let cancel=rpc.inner().request("project.matter.cancel",json!({"workspaceId":ws,"operationId":format!("cancel-{i}"),"revision":old["revision"],"matterId":old["matterId"],"reason":"Archived fixture"})).await.unwrap();
                    assert_eq!(cancel["ok"],true,"{old} {cancel}");
                }
                rpc.shutdown(true).await.unwrap();
                return;
            }
            let matter=rpc.inner().request("project.matter.create",json!({"workspaceId":ws,"operationId":"fixture-matter","brief":{"title":"Review","goal":"Check the project","doneMeans":"Report"}})).await.unwrap();
            assert_eq!(matter["ok"],true,"{matter}");
            let comment=rpc.inner().request("project.matter.comment",json!({"workspaceId":ws,"operationId":"review-note","matterId":matter["matterId"],"body":"Verify the changes."})).await.unwrap();
            assert_eq!(comment["ok"],true);
            let detail=rpc.matter_get(&peer_desktop_nsh::rpc::MatterGetRequest{workspace_id:ws.clone(),matter_id:matter["matterId"].as_str().unwrap().into(),after_seq:None,activity_limit:50,run_limit:20}).await.unwrap().unwrap();
            assert_eq!(detail.done_means,["Report"]);
            assert!(detail.activities.iter().any(|a|a.body=="Verify the changes."&&a.actor_label=="你"));
            let preview=rpc.matter_close_preview(&ws,&detail.matter_id).await.unwrap();
            assert!(preview.ok && preview.closing_blockers.iter().any(|b|b.display_label(peer_desktop_nsh::ui::i18n::Locale::ZhCn)=="存在未完成的验收条件"));
            assert!(detail.activities.iter().any(|a|a.body=="Review"&&a.actor_label=="你"));
            assert!(detail.activities.iter().all(|a|!a.body.trim().is_empty()&&!matches!(a.actor_label.as_str(),"host"|"user")));
            rpc.shutdown(true).await.unwrap();
        });
    }
    let result = rt.block_on(async {
        timeout(
            Duration::from_secs(55),
            run(bridge.clone(), project, unlock, working, busy),
        )
        .await
    });
    bridge.shutdown_blocking(true, Duration::from_secs(5));
    result.unwrap();
}
async fn run(bridge: Arc<RuntimeBridge>, project: bool, unlock: bool, working: bool, busy: bool) {
    let listener = TcpListener::bind(std::env::var("NSH_BIND").unwrap())
        .await
        .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            tokio::spawn(serve(socket, tx.clone()));
        }
    });

    bridge.start_core_worker();
    let ws = loop {
        let s = bridge.snapshot();
        if s.ready {
            assert!(s.connected, "{:?}", s.last_error);
            if let Some(b) = s.bots.iter().find(|b| b.is_global() != project) {
                break b.workspace_id.clone();
            }
        }
        sleep(Duration::from_millis(20)).await;
    };
    if project {
        bridge.send_ui_command(AppCommand::SelectWorkspace(ws.clone()));
        bridge.send_worker_command(AppCommand::RequestConversation {
            workspace_id: ws.clone(),
            before: None,
        });
        bridge.send_worker_command(AppCommand::RequestProjection(ws.clone()));
        if working {
            timeout(Duration::from_secs(10), async {
                while !bridge
                    .snapshot()
                    .projections
                    .get(&ws)
                    .is_some_and(|p| p.archived_count() == 65 && p.active_items().is_empty())
                {
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("65 archived, zero active");
            let home = PathBuf::from(std::env::var_os("PEER_AGENT_HOME").unwrap());
            let cfg = LocalCoreClientConfig::new(&home)
                .with_transport(TransportMode::Daemon)
                .with_binary_path(locate_peer_native_binary().unwrap())
                .with_client_info("peer-desktop", env!("CARGO_PKG_VERSION"));
            let rpc = PeerRpcClient::connect(cfg).await.unwrap();
            let m=rpc.inner().request("project.matter.create",json!({"workspaceId":ws,"operationId":"fresh","brief":{"title":"核对交付目录和变更记录","goal":"Verify archive","doneMeans":"Report"}})).await.unwrap();
            assert_eq!(m["ok"], true, "{m}");
            let started = std::time::Instant::now();
            let ack=rpc.inner().request("project.bot.submitInput",json!({"workspaceId":ws,"matterId":m["matterId"],"inputId":"run-fresh","surface":"desktop","text":"dispatch-r14"})).await.unwrap();
            assert_eq!(ack["ok"], true, "{ack}");
            loop {
                let s = bridge.snapshot();
                let p = &s.projections[&ws];
                let active = p.active_items();
                if active.len() == 1
                    && active[0].matter_id == m["matterId"]
                    && active[0]
                        .presentation
                        .as_ref()
                        .is_some_and(|v| v.badge_label.zh == "执行中")
                {
                    assert_eq!(p.archived_count(), 65);
                    eprintln!(
                        "0 -> 1 active after 65 archived in {:?}: {:?}",
                        started.elapsed(),
                        active[0]
                    );
                    break;
                }
                if started.elapsed() > Duration::from_secs(15) {
                    let detail = rpc
                        .inner()
                        .request(
                            "project.matter.get",
                            json!({"workspaceId":ws,"matterId":m["matterId"]}),
                        )
                        .await;
                    panic!("active {active:?}, detail {detail:?}");
                }
                sleep(Duration::from_millis(20)).await;
            }
            return;
        }
        if unlock {
            verify_unlock(&bridge, &ws, &mut rx).await;
            return;
        }
        timeout(Duration::from_secs(8), async {
            loop {
                let s = bridge.snapshot();
                if s.conversations
                    .get(&ws)
                    .is_some_and(|c| !c.messages.is_empty())
                    && s.projections
                        .get(&ws)
                        .is_some_and(|p| !p.active_items().is_empty())
                {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("project history and active matter");
    }
    if bridge.snapshot().capture_input_source(&ws).is_none() {
        bridge.send_worker_command(AppCommand::RequestConversation {
            workspace_id: ws.clone(),
            before: None,
        });
        bridge.send_worker_command(AppCommand::ReadAccess(ws.clone()));
    }
    timeout(Duration::from_secs(8), async {
        while bridge.snapshot().capture_input_source(&ws).is_none() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("registered workspace, access and logical conversation");
    if busy {
        let control = tokio::task::spawn_blocking(move || busy_controls(bridge, ws)).await;
        FINISH_BUSY.notify_one();
        control.expect("busy composer assertions");
        return;
    }
    let png = nsh_core::image::rgba_png(2, 1, &[229, 57, 53, 255, 30, 136, 229, 255]);
    let cases = if project {
        ["fixture-hello", "fixture-reject-image", "?"]
    } else {
        ["fixture-hello", "你能看到这个图吗", "fixture-fail"]
    };
    let mut original_image = None;
    for (index, text) in cases.into_iter().enumerate() {
        let id = format!("fixture-input-{index}");
        let mut event = nsh_core::PasteEvent::new("");
        if index == 1 {
            event.files.push(nsh_core::PastedFile::new(
                "test.png",
                "image/png",
                png.clone(),
            ));
        }
        let (attachments, _) =
            peer_desktop_nsh::ui::composer::attachments::attachments_from_paste(&event, "fixture");
        let sent_image = (project && index == 1).then(|| attachments.clone());
        bridge.send_worker_command(AppCommand::SendBotMessage {
            source: Some(
                bridge
                    .snapshot()
                    .capture_input_source(&ws)
                    .expect("current click source"),
            ),
            workspace_id: ws.clone(),
            input_id: id.clone(),
            text: text.into(),
            quote: None,
            attachments,
            runtime_override: None,
        });

        let mut streamed = false;
        let fails = if project { index == 1 } else { index == 2 };
        let mut prior = None;
        timeout(Duration::from_secs(15), async {
            loop {
                sleep(Duration::from_millis(15)).await;
                let s = bridge.snapshot();
                let Some(c) = s.conversations.get(&ws) else {
                    continue;
                };
                streamed |= c
                    .messages
                    .iter()
                    .any(|m| m.streaming && m.content.contains("fixture-stream"));
                if let Some(row) = c
                    .messages
                    .iter()
                    .find(|m| m.input_id.as_deref() == Some(&id))
                {
                    if prior != Some(row.delivery_state) {
                        eprintln!(
                            "project={project} message={index} state={:?} cards={:?}",
                            row.delivery_state,
                            c.messages.iter().flat_map(|m| &m.cards).collect::<Vec<_>>()
                        );
                        prior = Some(row.delivery_state);
                    }
                    if fails
                        && row.delivery_state == DeliveryReceiptState::NeedsRecovery
                        && let Some((reply, failure)) = c
                            .messages
                            .iter()
                            .filter(|m| m.reply_to.contains(&row.id))
                            .find_map(|m| {
                                m.cards.iter().find_map(|card| match card {
                                    peer_desktop_nsh::rpc::ConversationCard::Failure(f)
                                        if !f.turn_id.is_empty()
                                            && !f.friendly_message.is_empty()
                                            && (if project {
                                                m.role == ConversationRole::Assistant
                                                    && !m.streaming
                                                    && m.turn_id.as_deref()
                                                        == Some(f.turn_id.as_str())
                                                    && !f.friendly_message.trim().is_empty()
                                            } else {
                                                f.retryable
                                            }) =>
                                    {
                                        Some((m, f))
                                    }
                                    _ => None,
                                })
                            })
                    {
                        if let Some(sent) = &sent_image {
                            // The 400 has free text only. It cannot establish a cause or safe retry.
                            assert_eq!(failure.cause_code, "UNKNOWN");
                            assert_eq!(
                                failure.friendly_message,
                                "还不能确认是否已发送，请先核对记录。"
                            );
                            assert!(reply.content.is_empty());
                            assert_eq!(row.role, ConversationRole::User);
                            assert_eq!(row.content, text);
                            assert_eq!(&row.attachments, sent);
                            original_image = Some((row.id.clone(), sent.clone()));
                        }
                        break;
                    }
                    if !fails
                        && row.delivery_state == DeliveryReceiptState::Replied
                        && c.messages.iter().any(|m| {
                            m.content.contains("fixture-stream-done")
                                && !m.streaming
                                && m.reply_to.contains(&row.id)
                        })
                    {
                        let details = &c
                            .messages
                            .iter()
                            .find(|m| {
                                m.content.contains("fixture-stream-done")
                                    && !m.streaming
                                    && m.reply_to.contains(&row.id)
                            })
                            .unwrap()
                            .details;
                        assert_eq!(details.output, Some(8), "{details:?}");
                        assert_eq!(
                            details.read,
                            Some(if index == 0 { 6 } else { 0 }),
                            "{details:?}"
                        );
                        assert_eq!(details.input.unwrap() + details.read.unwrap(), 16);
                        break;
                    }
                }
            }
        })
        .await
        .expect("desktop send did not reach a terminal receipt");
        let req = rx.try_recv().unwrap();
        if project {
            // Older turns may legitimately include the same image in their history.
            let last = req["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(last["role"], "user");
            let content = &last["content"];
            if let Some(parts) = content.as_array() {
                let texts = parts
                    .iter()
                    .filter(|p| p["type"] == "text")
                    .map(|p| p["text"].as_str().unwrap())
                    .filter(|t| !t.starts_with("<state-delta>"))
                    .collect::<Vec<_>>();
                assert_eq!(texts, [text]);
                assert_eq!(
                    parts.iter().filter(|p| p["type"] == "image_url").count(),
                    usize::from(index == 1)
                );
            } else {
                assert_eq!(
                    content.as_str().unwrap().split("\n\n<state-delta>").next(),
                    Some(text)
                );
            }
            if let Some((original_id, sent)) = &original_image {
                let snapshot = bridge.snapshot();
                let mut images = snapshot.conversations[&ws].messages.iter().filter(|m| {
                    m.role == ConversationRole::User
                        && m.input_id.as_deref() == Some("fixture-input-1")
                });
                let image = images.next().unwrap();
                assert!(images.next().is_none());
                assert_eq!(&image.id, original_id);
                assert_eq!(image.content, cases[1]);
                assert_eq!(image.delivery_state, DeliveryReceiptState::NeedsRecovery);
                assert_eq!(&image.attachments, sent);
            }
        }
        if !fails {
            assert!(streamed)
        }
        if index == 1 {
            let state = bridge.snapshot();
            let persisted = state.conversations[&ws]
                .messages
                .iter()
                .find(|row| row.input_id.as_deref() == Some(&id))
                .unwrap();
            assert!(
                persisted
                    .attachments
                    .iter()
                    .any(|a| a.data_url.is_some() || a.blob_digest.is_some())
            );
            let last = req["messages"].as_array().unwrap().last().unwrap();
            assert!(last["content"].as_array().unwrap().iter().any(|block| {
                block["type"] == "image_url"
                    && block["image_url"]["url"]
                        .as_str()
                        .is_some_and(|url| url.starts_with("data:image/png;base64,"))
            }));
        }
        eprintln!("case {index} complete, streamed={streamed}");
    }
    if project {
        assert!(original_image.is_some());
        assert!(matches!(
            rx.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
    }
}

fn busy_controls(bridge: Arc<RuntimeBridge>, ws: String) {
    use peer_desktop_nsh::state::worker_queue::QueueTargetKey;

    #[component]
    fn BusyRoot() -> impl IntoElement {
        peer_shell(ShellProps {
            initial_work_panel_open: false,
            subscribe_bridge: true,
            webview_available_override: Some(false),
            ..Default::default()
        })
    }

    fn until(
        app: &mut nsh_testing::Headless,
        what: &str,
        ready: impl Fn(&nsh_testing::Headless) -> bool,
    ) {
        let start = std::time::Instant::now();
        while !ready(app) {
            assert!(start.elapsed() < Duration::from_secs(7), "{what}");
            app.wait(Duration::from_millis(20)).unwrap();
        }
    }

    let mut config = desktop_config(nsh_testing::windowed_root::<BusyRoot>());
    config.environment.reduce_motion = true;
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.first_render().unwrap();
    let edit = "id:message-editor";
    let send = "id:composer-send";
    let stop = "id:composer-stop";
    app.wait_for(edit).unwrap();
    app.type_text(edit, "fixture-busy-744").unwrap();
    app.wait_for(send).unwrap();
    app.press(send).unwrap();
    until(
        &mut app,
        "first turn must stream and the exact plain input must clear",
        |a| {
            a.screen().matches(stop).unwrap()
                && a.screen().input_text(edit).unwrap() == Some("")
                && bridge.snapshot().conversations.get(&ws).is_some_and(|c| {
                    c.live_turn.is_some()
                        && c.messages
                            .iter()
                            .any(|m| m.streaming && m.content.contains("fixture-stream"))
                })
        },
    );
    let initial = bridge.snapshot();
    let thread = &initial.conversations[&ws];
    let turn = thread.live_turn.as_ref().unwrap().turn_id.clone();
    let key = QueueTargetKey::main_chat(ws.clone(), thread.logical_conversation_id.clone());
    assert!(!key.target_id.is_empty() && !key.target_id.starts_with("bot:"));
    until(&mut app, "active versioned queue", |_| {
        let q = bridge.worker_queues.get(&key);
        q.has_authoritative_projection() && q.is_turn_active() && q.items.is_empty()
    });
    let mut revision = bridge.worker_queues.get(&key).state_revision;
    let mut image = nsh_core::PasteEvent::new("");
    image.files.push(nsh_core::PastedFile::new(
        "clip.png",
        "image/png",
        nsh_core::image::rgba_png(1, 1, &[229, 57, 53, 255]),
    ));
    let (original, _) =
        peer_desktop_nsh::ui::composer::attachments::attachments_from_paste(&image, "expected");
    assert_eq!(original.len(), 1);
    assert!(original[0].data_url.is_some());
    app.paste(edit, &image).unwrap();
    let mut ids = std::collections::HashSet::new();
    for (i, text) in ["第二条", "第三条"].into_iter().enumerate() {
        if i > 0 {
            // A queued receipt cannot clear an image. Make the next edit
            // explicitly, retaining that same selection.
            assert_eq!(app.screen().input_text(edit).unwrap(), Some("第二条"));
            app.press(edit).unwrap();
            app.press_key("mod+a").unwrap();
            app.press_key("Backspace").unwrap();
        }
        app.type_text(edit, text).unwrap();
        app.wait_for(stop).unwrap();
        app.wait_for(send).unwrap();
        if i == 0 {
            app.press_key("Enter").unwrap();
        } else {
            app.press(send).unwrap();
        }
        until(
            &mut app,
            "queued on same active turn without a timeline echo",
            |a| {
                let q = bridge.worker_queues.get(&key);
                let s = bridge.snapshot();
                q.has_authoritative_projection()
                    && q.state_revision > revision
                    && q.queued_count() == Some(i + 1)
                    && a.screen().matches("id:queued-messages-tray").unwrap()
                    && !s.conversations[&ws]
                        .messages
                        .iter()
                        .any(|m| m.content == text)
            },
        );
        app.wait_for(&format!("id:queued-row-{i}")).unwrap();
        app.wait_for(stop).unwrap();
        let q = bridge.worker_queues.get(&key);
        revision = q.state_revision;
        assert!(q.is_turn_active());
        assert_eq!(q.items.len(), i + 1);
        let row = &q.items[i];
        assert!(!row.queue_id.is_empty() && ids.insert(row.queue_id.clone()));
        assert_eq!(row.full_text, text);
        assert_eq!(row.attachments.len(), 1);
        assert_eq!(row.attachments[0].name, "clip.png");
        assert!(row.attachments[0].path.is_none());
        assert!(row.attachments[0].data_url == original[0].data_url);
        let snap = bridge.snapshot();
        let current = &snap.conversations[&ws];
        assert_eq!(current.live_turn.as_ref().unwrap().turn_id, turn);
        assert!(
            !current
                .messages
                .iter()
                .any(|m| matches!(m.content.as_str(), "第二条" | "第三条"))
        );
    }
}

async fn seed_unknown(bin: PathBuf) {
    use peer_store::matter::v10::{Fence, MatterKernelV10, Operation, Transition};
    let home = PathBuf::from(std::env::var_os("PEER_AGENT_HOME").unwrap());
    let cfg = LocalCoreClientConfig::new(&home)
        .with_transport(TransportMode::Stdio)
        .with_binary_path(bin)
        .with_client_info("peer-desktop", env!("CARGO_PKG_VERSION"));
    let rpc = PeerRpcClient::connect(cfg).await.unwrap();
    let ws = rpc.create_managed_bot("大皮").await.unwrap().workspace_id;
    let bots = rpc
        .inner()
        .request("project.bot.list", json!({}))
        .await
        .unwrap();
    let bot = bots["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["workspaceId"] == ws)
        .unwrap();
    let image = json!({"id":"img","name":"test.png","mimeType":"image/png","kind":"image","size":68,
        "dataUrl":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="});
    for (id, text) in [
        ("old", "never replay"),
        ("image", "check image"),
        ("question", "?"),
    ] {
        let mut payload = json!({"workspaceId":ws,"inputId":id,"text":text,"surface":"desktop"});
        if id == "image" {
            payload["attachments"] = json!([image]);
        }
        let r = rpc
            .inner()
            .request("project.bot.submitInput", payload)
            .await
            .unwrap();
        assert_eq!(r["delivery"], "queued", "{r}");
    }
    rpc.shutdown(true).await.unwrap();
    // Inject the interruption offline in this test's isolated home only.
    let mut k = MatterKernelV10::open_live(&home).unwrap();
    let snap = k
        .read_bot_projection_snapshot(
            &ws,
            bot["botId"].as_str().unwrap(),
            bot["logicalConversationId"].as_str().unwrap(),
            None,
            32,
        )
        .unwrap();
    let old = snap.attempts.iter().find(|a| a.input_id == "old").unwrap();
    let writer = k
        .acquire_or_renew_workspace_lease(&ws, "fixture", Some(snap.generation), 1, 100)
        .unwrap();
    let fence = Fence {
        workspace: &ws,
        owner: "fixture",
        generation: writer.generation,
        now: 2,
    };
    k.transition_attempt(
        Operation {
            key: "interrupted",
            fence,
        },
        &old.attempt_id,
        old.version,
        Transition::EffectUnknown,
    )
    .unwrap();
}

async fn verify_unlock(
    bridge: &RuntimeBridge,
    ws: &str,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Value>,
) {
    use peer_contract::projection::AttemptState;
    use peer_desktop_nsh::state::delivery::Recovery;
    // The foreground host can acquire its writer lease between verification
    // and confirmation. A new generation invalidates the old action pair.
    let mut streamed = HashSet::new();
    'projection: loop {
        let (generation, check, confirm) = loop {
            sleep(Duration::from_millis(30)).await;
            let s = bridge.snapshot();
            let Some(p) = s.projections.get(ws) else {
                continue;
            };
            if !s.conversations.get(ws).is_some_and(|c| c.read.confirmed) || p.attempts.len() != 3 {
                continue;
            }
            assert_eq!(
                p.attempts
                    .iter()
                    .filter(|a| a.state == AttemptState::Queued)
                    .count(),
                2
            );
            let old = p.attempts.iter().find(|a| a.input_id == "old").unwrap();
            assert_eq!(old.state, AttemptState::EffectUnknown);
            let attempt = old.attempt_id.clone();
            let version = old.version;
            let generation = p.generation;
            let logical = p.logical_conversation_id.clone();
            break (
                generation,
                Recovery::Reconcile {
                    action: format!("reconcile-{attempt}"),
                    attempt: attempt.clone(),
                    logical: logical.clone(),
                    generation,
                    version,
                },
                Recovery::ConfirmSkip {
                    retry: false,
                    action: format!("confirm_skip_unknown-{attempt}"),
                    attempt,
                    logical,
                    generation,
                    version,
                },
            );
        };
        let dispatch = |a| bridge.send_worker_command(AppCommand::Recover(ws.into(), a));
        // A stale version cannot take the slot. The verified current version can
        // be confirmed immediately even if the automatic lookup has not returned.
        let mut stale = confirm.clone();
        if let Recovery::ConfirmSkip { version, .. } = &mut stale {
            *version += 1;
        }
        dispatch(stale);
        assert!(!bridge.snapshot().recovering.contains(ws));
        loop {
            sleep(Duration::from_millis(25)).await;
            let s = bridge.snapshot();
            assert!(s.command_error.is_none(), "{:?}", s.command_error);
            if !s.recovering.contains(ws) && s.projections[ws].generation != generation {
                assert!(rx.try_recv().is_err());
                eprintln!(
                    "Host generation changed during verification, rechecking the paused queue"
                );
                continue 'projection;
            }
            if s.checked_turns.get(ws) == Some(&check) {
                break;
            }
        }
        assert!(rx.try_recv().is_err());
        dispatch(confirm.clone());
        dispatch(confirm);
        loop {
            sleep(Duration::from_millis(15)).await;
            let s = bridge.snapshot();
            assert!(s.command_error.is_none(), "{:?}", s.command_error);
            for m in &s.conversations[ws].messages {
                if m.streaming && m.content.contains("fixture-stream") {
                    streamed.insert(m.turn_id.clone().unwrap());
                }
            }
            let p = &s.projections[ws];
            let attempts = &p.attempts;
            if p.generation != generation
                && !s.recovering.contains(ws)
                && attempts
                    .iter()
                    .any(|a| a.input_id == "old" && a.state == AttemptState::EffectUnknown)
            {
                assert!(rx.try_recv().is_err());
                assert!(streamed.is_empty());
                eprintln!(
                    "Stale confirmation correctly refused, verify and confirm the new generation"
                );
                continue 'projection;
            }
            if attempts
                .iter()
                .filter(|a| a.state == AttemptState::Answered)
                .count()
                == 2
            {
                let old = attempts.iter().find(|a| a.input_id == "old").unwrap();
                assert_eq!(old.state, AttemptState::Cancelled);
                assert!(!old.retryable);
                break 'projection;
            }
        }
    }
    assert_eq!(streamed.len(), 2);
    for expected in ["image_url", "?"] {
        let req = rx.try_recv().unwrap();
        let last = req["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .to_string();
        assert!(
            last.contains(expected) && !last.contains("never replay"),
            "{last}"
        );
    }
    assert!(rx.try_recv().is_err());
}
