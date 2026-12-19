#![forbid(unsafe_code)]
//! ADR 162 Wave 3. Only the model endpoint is scripted. Reads cross the NDJSON boundary.
#[allow(dead_code)]
#[path = "../../peer-project-agent/tests/support/project_agent_model.rs"]
mod model;
use peer_core_rpc::{
    CoreEngine, CoreServerConfig, PROTOCOL_VERSION, RawDaemonConnection, serve_connection,
};
use peer_project_agent::{
    NativeProjectHost, TurnEndKind,
    bot_bus::{self, BotBus, BotMailHub},
    host::IsolatedBotTurn,
    now_iso,
    runner::IsolatedBotContext,
};
use peer_protocol::{
    memory::MemorySourceOrigin,
    quiet_feed::{QuietFeedPage, parse_inline_entity_href},
};
use peer_runtime::CancellationToken;
use peer_store::matter::{Activity, MatterStore, MatterStoreError, event_waits::EventWait};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path, sync::Arc, time::Duration};

const URL: &str = "https://github.com/ly-ccx/Peer-Agent/actions/runs/49441374869/attempts/1";
const SECRET: &str = "ghp_abcdefghijklmnop";
struct Core {
    engine: Arc<CoreEngine>,
    rpc: RawDaemonConnection,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}
impl Core {
    async fn start(home: &Path) -> Self {
        let engine = CoreEngine::new(
            CoreServerConfig::new("test", home.to_owned()),
            CancellationToken::new(),
            None,
        )
        .unwrap();
        let (a, b) = tokio::io::duplex(512 * 1024);
        let (r, w) = tokio::io::split(a);
        let server = tokio::spawn(serve_connection(engine.clone(), r, w));
        let (r, w) = tokio::io::split(b);
        let mut core = Self {
            engine,
            rpc: RawDaemonConnection::from_io(r, w),
            server,
        };
        let init = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "client":{"name":"peer-desktop","version":"test"}, "externalCapabilities":[]
        });
        core.call("core.initialize", init).await;
        core
    }
    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.rpc
            .send_raw_request(method, params, Duration::from_secs(10))
            .await
            .unwrap()
            .unwrap()
    }
    async fn read(&mut self, id: &str, extra: Value) -> Value {
        let mut p = json!({"workspaceId":id,"view":"interactions","presentationOnly":true,"includeQuietFeed":true});
        p.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let page = self.call("project.bot.readConversation", p).await;
        assert_eq!(page["ok"], true, "{page}");
        page
    }
    async fn stop(self) {
        drop(self.rpc);
        self.server.await.unwrap().unwrap();
        self.engine.shutdown_and_drain().await;
    }
}

fn append(host: &NativeProjectHost, w: &str, row: Value) -> String {
    use peer_store::matter::v10 as db;
    let mut k = db::MatterKernelV10::open_live(host.data_home()).unwrap();
    let bot = host.profiles().read(w).unwrap().registration_id.unwrap();
    let l = k.logical_for_bot(w, &bot).unwrap().unwrap();
    let writer = k.workspace_writer_state(w).unwrap().unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let fence = db::Fence {
        workspace: w,
        owner: &writer.owner,
        generation: writer.generation,
        now,
    };
    let generation = k.foreground_head(w, &bot, &l).unwrap().generation;
    let input = row["id"].as_str().unwrap();
    let at = chrono::DateTime::parse_from_rfc3339(row["createdAt"].as_str().unwrap())
        .unwrap()
        .timestamp_millis();
    match row["kind"].as_str().unwrap() {
        "user_input" => {
            let a = k
                .admit_foreground(db::ForegroundSubmission {
                    workspace: w,
                    bot: &bot,
                    logical: &l,
                    generation,
                    input,
                    text: row["content"].as_str().unwrap(),
                    question: None,
                    admission: None,
                    now: at,
                })
                .unwrap();
            k.transition_attempt(
                db::Operation {
                    fence,
                    key: &format!("cancel-{input}"),
                },
                &a,
                1,
                db::Transition::Cancelled,
            )
            .unwrap();
        }
        "agent_reply" => {
            k.enqueue_digest(fence,&bot,&l,&json!({"id":format!("digest:{w}:2026-01-01"),"kind":"agent_reply","role":"assistant","content":row["content"],"createdAt":row["createdAt"],"meta":{"digestDate":"2026-01-01","surfacing":"digest"}})).unwrap();
        }
        "agent_turn" => {
            let db::BackgroundClaim::New { attempt, turn } = k
                .claim_background(
                    fence,
                    &bot,
                    &l,
                    generation,
                    &[input.to_owned()],
                    &"a".repeat(64),
                    None,
                )
                .unwrap()
            else {
                panic!()
            };
            let c = db::ForegroundExecution {
                fence,
                bot: &bot,
                logical: &l,
                generation,
                attempt: &attempt,
                turn: &turn,
                lease_generation: 1,
            };
            let mut m = row;
            m["turnId"] = json!(turn);
            m["id"] = json!(turn);
            m["quietSummary"] = json!({"schemaVersion":1,"disposition":"quiet_settled","durationMs":1,"commandCount":0,"toolCount":0,"triggerKind":"timer"});
            k.record_foreground_execution(c, &m, &[]).unwrap();
            k.end_background(c, db::BackgroundEnd::Silent).unwrap();
            return turn;
        }
        _ => panic!(),
    }
    let mut id = None;
    while let Some(next) = k.commit_next_timeline_item(fence, &l).unwrap() {
        id = Some(next)
    }
    id.unwrap()
}

fn bind(host: &NativeProjectHost, root: &Path, name: &str) -> (String, String) {
    let repo = root.join(name);
    std::fs::create_dir(&repo).unwrap();
    let (ws, p) = host.bind_workspace(&repo, Some(name)).unwrap();
    host.ensure_lease(&ws.workspace_id).unwrap();
    (ws.workspace_id, host.logical_main(&p).unwrap())
}

async fn deliver(home: &Path, host: &NativeProjectHost, peer: &str, id: &str) -> (Value, String) {
    let bus = BotBus::open(home).unwrap();
    let request = json!({
        "mailKind":"question", "idempotencyKey":"ci", "recipientBotId":id,
        "title":"Build", "summary":format!("CI {SECRET}")
    });
    let mail = BotMailHub(&bus)
        .send(peer, "run", None, serde_json::from_value(request).unwrap())
        .unwrap();
    let conv = uuid::Uuid::new_v4().to_string();
    let batch = bus
        .store
        .transaction(|tx| {
            let items = tx.claim(id, bot_bus::now() + 5000)?;
            tx.bind_turn(&items, &conv)?;
            Ok(items)
        })
        .unwrap();
    assert_eq!(batch.len(), 1);
    let delivery = &batch[0].delivery_id;
    assert_eq!(mail["deliveryId"], *delivery);
    // An unrecognized command name must still be redacted in the persisted preview.
    let server = model::start_mock_server(vec![
        Box::new(|_| model::sse_tool_call("probe", &format!("git_{SECRET}"), &json!({}))),
        Box::new(|_| model::sse_text("NO_REPLY")),
    ]);
    let result = host
        .run_isolated_bot_turn(
            IsolatedBotTurn {
                workspace_id: id,
                conversation_id: &conv,
                input_id: delivery,
                text: &json!(batch).to_string(),
                attachments: vec![],
                context: IsolatedBotContext {
                    bus_delivery_ids: vec![delivery.clone()],
                    bus_origin: Some((MemorySourceOrigin::InterBotMail, delivery.clone())),
                    background: true,
                    allow_quiet: true,
                    public_history: None,
                    page_output: None,
                    group_origin: None,
                    capability_ceiling: Some(vec!["local.bus.list_bots".into()]),
                },
            },
            &model::mock_model(&server.endpoint),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        matches!(result.end, TurnEndKind::QuietSettled { .. })
            || matches!(result.end,TurnEndKind::ReplyCommitted{ref message_id} if message_id=="silent"),
        "{:?}",
        result.end
    );
    let child = host
        .conversations()
        .read_committed_message(&conv, &result.turn_id)
        .unwrap();
    let persisted = &child.history.messages[0];
    assert_eq!(persisted["causalMailId"], *delivery);
    assert!(!persisted["quietSummary"].to_string().contains(SECRET));
    bus.finish_deliveries(&batch, false, None).unwrap();
    (mail, result.turn_id)
}

fn dispatch(home: &Path, id: &str) -> EventWait {
    let at = now_iso();
    let deadline = chrono::Utc::now() + chrono::Duration::hours(1);
    let wait = EventWait {
        wait_id: "ci".into(),
        bot_id: id.into(),
        matter_id: Some("m504".into()),
        conversation_id: None,
        kind: "workflow_run".into(),
        once: true,
        filter_json: json!({"runId":49441374869_u64}),
        source_id: "github".into(),
        cursor: json!({"url":URL}),
        deadline_at: Some(deadline.to_rfc3339()),
        deadline_ms: Some(deadline.timestamp_millis()),
        status: "armed".into(),
        outcome_json: None,
        created_at: at.clone(),
        updated_at: at.clone(),
        version: 1,
    };
    let document = json!({
        "title":"Build", "goal":format!("CI {SECRET}"), "doneMeans":"green",
        "status":"pending", "revision":1, "briefRevision":1,
        "origin":{"kind":"explicit_user","ref":"op"}, "needsYou":false,
        "cancelSettling":false, "deliveryHistory":[], "createdAt":at,
        "updatedAt":at, "lastEffectiveChangeAt":at
    });
    MatterStore::new(home)
        .with_registration(|home, w| {
            peer_project_agent::BotProfileStore::new(home)
                .read(w)?
                .registration_id
        })
        .write::<_, MatterStoreError>(id, |tx| {
            tx.create("m504", document)?;
            let run = json!({
                "sessionId":"worker504", "state":"running", "followUpEpoch":0,
                "role":"worker", "executionMode":"write"
            });
            tx.link_run("m504", "worker504", 0, &run)?;
            {
                let kind = "run_dispatched";
                let mut activity = Activity {
                    activity_id: kind.into(),
                    seq: 0,
                    kind: kind.into(),
                    actor_kind: "host".into(),
                    body: "PR #504".into(),
                    payload: json!({"engine":"codex","sessionId":"worker504"}),
                    operation_id: "op".into(),
                    created_at: at.clone(),
                };
                tx.activity("m504", &mut activity)?;
            }
            tx.arm_wait(&wait)
        })
        .unwrap();
    use peer_store::matter::v10::{Evidence, Fence, MatterKernelV10, Operation, Run};
    let now = chrono::Utc::now().timestamp_millis();
    let lease = MatterStore::new(home)
        .acquire_worker_run_lease(id, "m504", "worker504", 0, now)
        .unwrap();
    let mut k = MatterKernelV10::open_live(home).unwrap();
    let writer = k.workspace_writer_state(id).unwrap().unwrap();
    k.settle_run(
        Operation {
            key: "settle-504",
            fence: Fence {
                workspace: id,
                owner: &writer.owner,
                generation: writer.generation,
                now,
            },
        },
        Run {
            matter: "m504",
            run: "worker504",
            version: 1,
            epoch: 0,
        },
        Evidence {
            report_digest: "report-504",
            commit: None,
            evidence_refs: vec!["CI".into()],
            outcome: "completed",
            lease_token: lease.fencing_token,
        },
    )
    .unwrap();
    wait
}

fn fire(home: &Path, mut wait: EventWait) {
    wait.status = "fired".into();
    wait.updated_at = now_iso();
    wait.version += 1;
    wait.outcome_json = Some(json!({"summary":format!("green {SECRET}")}));
    MatterStore::new(home)
        .write::<_, MatterStoreError>(&wait.bot_id, |tx| tx.finish_wait(&wait))
        .unwrap();
}

fn items(page: &Value) -> &[Value] {
    page["quietFeed"]["items"].as_array().unwrap()
}

fn kinds(page: &Value) -> Vec<&str> {
    items(page)
        .iter()
        .map(|i| i["payload"]["kind"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn mail_to_reply_and_cold_read() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut core = Core::start(home.path()).await;
    let host = core.engine.project_host.host().clone();
    let (id, conv) = bind(&host, root.path(), "main_bot");
    let (peer, _) = bind(&host, root.path(), "落潮");
    let (other, _) = bind(&host, root.path(), "outsider_bot");
    let user = append(
        &host,
        &id,
        json!({"id":"user","role":"user","kind":"user_input","content":"继续推进 #504，等 CI 结束告诉我结果","createdAt":now_iso()}),
    );
    let (mail, child_turn) = Box::pin(deliver(home.path(), &host, &peer, &id)).await;
    let first = core.read(&id, json!({})).await;
    assert_eq!(first["messages"].as_array().unwrap().len(), 1);
    assert_eq!(first["messages"][0]["id"], user);
    assert_eq!(kinds(&first), ["cross_bot_mail", "silent_turn"], "{first}");
    let inbound = &items(&first)[0]["payload"];
    assert_eq!(inbound["direction"], "inbound");
    assert_eq!(inbound["messageId"], mail["messageId"]);
    assert_eq!(inbound["deliveryId"], mail["deliveryId"]);
    assert!(inbound["preview"].as_str().unwrap().contains("[redacted]"));
    let silent = &items(&first)[1]["payload"];
    let turn = silent["turnId"].as_str().unwrap();
    assert_ne!(
        turn, child_turn,
        "summary must not resolve the private trace"
    );
    assert_eq!(silent["causalMailId"], mail["deliveryId"]);
    let summary = &silent["summary"];
    assert_eq!(summary["triggerKind"], "bot_bus_mail");
    assert_eq!(summary["commandCount"], 1);
    assert_eq!(summary["toolCount"], 1);
    assert!(summary["durationMs"].as_u64().unwrap() > 0);
    assert!(
        summary["stepsPreview"][0]["label"]
            .as_str()
            .unwrap()
            .contains("[redacted]")
    );
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM bus_quiet_sources"), 1);
    assert_eq!(count("SELECT count(*) FROM timeline_outbox"), 1);
    assert_eq!(count("SELECT count(*) FROM turn_attempts"), 1);
    assert!(
        !home
            .path()
            .join("conversations")
            .join(format!("{conv}.jsonl"))
            .exists()
    );
    assert!(!first.to_string().contains(&child_turn));
    assert!(!first.to_string().contains(SECRET));
    for key in ["rounds", "traceRef", "meta", "userInputs", "replyTo"] {
        assert!(silent.get(key).is_none(), "{key}");
    }
    drop(db);
    let wait = dispatch(home.path(), &id);
    let armed = core.read(&id, json!({})).await;
    assert_eq!(armed["quietFeedStatus"], "full");
    assert_eq!(items(&armed)[3]["payload"]["sessionId"], "worker504");
    assert_eq!(
        kinds(&armed),
        [
            "cross_bot_mail",
            "silent_turn",
            "worker_handoff",
            "worker_delivery"
        ]
    );
    let live = &armed["quietFeed"]["activeWaits"];
    assert_eq!(live.as_array().unwrap().len(), 1);
    assert_eq!(live[0]["status"], "armed");
    assert_eq!(live[0]["waitId"], "ci");
    assert_eq!(live[0]["externalUrl"], URL);
    assert_eq!(
        live[0]["deadlineAt"],
        wait.deadline_at.as_ref().unwrap().as_str()
    );
    let version = &armed["quietFeed"]["feedVersion"];
    let conditional = json!({"quietFeedVersion":version});
    let unchanged = core.read(&id, conditional.clone()).await;
    assert_eq!(unchanged["quietFeedStatus"], "unchanged");
    assert!(unchanged.get("quietFeed").is_none());
    fire(home.path(), wait);
    let mut reply = "CI 已通过".to_owned();
    for (label, href) in [
        ("事项", "matter:m504".into()),
        ("会话", "session:worker504".into()),
        (
            "来信",
            format!("mail:{}", mail["deliveryId"].as_str().unwrap()),
        ),
        ("守望", "wait:ci".into()),
    ] {
        assert!(parse_inline_entity_href(&href).is_some());
        reply.push_str(&format!(" [{label}]({href})"));
    }
    append(
        &host,
        &id,
        json!({"id":"reply","turnId":"visible","kind":"agent_reply","role":"assistant","content":reply,"createdAt":now_iso()}),
    );
    let done = core.read(&id, conditional).await;
    assert!(
        done["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["content"] == reply),
        "{done}"
    );
    assert_eq!(done["quietFeedStatus"], "full");
    let feed = &done["quietFeed"];
    assert_ne!(&feed["feedVersion"], version);
    assert_eq!(feed["activeWaits"], json!([]));
    assert_eq!(feed["degradedSources"], json!([]));
    assert!(!feed.to_string().contains(SECRET));
    let settled = &items(&done).last().unwrap()["payload"];
    assert_eq!(settled["kind"], "event_wait_settled");
    assert_eq!(settled["finalStatus"], "fired");
    assert_eq!(settled["waitId"], "ci");
    assert_eq!(settled["outcomeSummary"], "green [redacted]");
    assert_eq!(items(&done).len(), 5);
    let page: QuietFeedPage = serde_json::from_value(feed.clone()).unwrap();
    assert!(page.items.windows(2).all(|p| p[0].sort_key < p[1].sort_key));
    assert_eq!(
        page.items
            .iter()
            .map(|i| &i.id)
            .collect::<BTreeSet<_>>()
            .len(),
        page.items.len()
    );
    drop(host);
    core.stop().await;
    let mut cold = Core::start(home.path()).await;
    let restored = cold.read(&id, json!({})).await;
    assert_eq!(restored["quietFeedStatus"], "full");
    assert_eq!(restored["quietFeed"], *feed);
    assert_eq!(
        serde_json::to_vec(&restored["quietFeed"]).unwrap(),
        serde_json::to_vec(feed).unwrap()
    );
    for target in [
        json!({"kind":"silent_turn","turnId":turn}),
        json!({"kind":"cross_bot_mail","deliveryId":mail["deliveryId"]}),
        json!({"kind":"cross_bot_mail","messageId":mail["deliveryId"]}),
        json!({"kind":"cross_bot_mail","messageId":mail["messageId"],"deliveryId":mail["deliveryId"]}),
        json!({"kind":"matter","matterId":"m504"}),
        json!({"kind":"event_wait","waitId":"ci"}),
    ] {
        for ws in [&id, &other] {
            let result = cold
                .call(
                    "project.bot.readQuietItemDetail",
                    json!({"workspaceId":ws,"target":target}),
                )
                .await;
            if ws == &id {
                assert_eq!(result["ok"], true, "{target} {result}");
                assert_eq!(result["detail"]["kind"], target["kind"]);
                if target["kind"] == "cross_bot_mail" {
                    assert_eq!(result["detail"]["messageId"], mail["messageId"]);
                    assert_eq!(result["detail"]["deliveryId"], mail["deliveryId"]);
                }
                assert!(serde_json::to_vec(&result["detail"]).unwrap().len() <= 65536);
                assert!(!result.to_string().contains(SECRET));
            } else {
                assert_eq!(result, json!({"ok":false,"code":"NOT_FOUND"}));
            }
        }
    }
    for invalid in [
        json!({"kind":"cross_bot_mail","deliveryId":mail["messageId"]}),
        json!({"kind":"cross_bot_mail","messageId":"wrong","deliveryId":mail["deliveryId"]}),
    ] {
        let rejected = cold
            .call(
                "project.bot.readQuietItemDetail",
                json!({"workspaceId":id,"target":invalid}),
            )
            .await;
        assert_eq!(rejected, json!({"ok":false,"code":"NOT_FOUND"}));
    }
    let thread = cold
        .call(
            "project.bot.readConversation",
            json!({"workspaceId":id,"matterId":"m504","includeQuietFeed":true}),
        )
        .await;
    assert_eq!(thread["code"], "HistoricalSourceUnavailable");
    assert!(thread.get("quietFeed").is_none() && thread.get("quietFeedStatus").is_none());
    let scope = |tid: &str| json!({"workspaceId":id,"target":{"kind":"silent_turn","turnId":tid}});
    let private = cold
        .call("project.bot.readQuietItemDetail", scope(&child_turn))
        .await;
    assert_eq!(private["code"], "NOT_FOUND");
    let detail = cold
        .call("project.bot.readQuietItemDetail", scope(turn))
        .await;
    assert!(detail["detail"]["traceRef"].is_null());
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let child: String = db
        .query_row(
            "SELECT child_id FROM bus_quiet_sources WHERE public_id=?",
            [turn],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!detail.to_string().contains(&child));
    assert!(
        db.execute("UPDATE bus_quiet_sources SET private_turn='forged'", [])
            .is_err()
    );
    drop(db);
    cold.stop().await;
    let bus = home.path().join("coordination/bot-bus.sqlite");
    std::fs::write(&bus, b"not a sqlite database").unwrap();
    let mut isolated = Core::start(home.path()).await;
    let page = isolated.read(&id, json!({})).await;
    assert_eq!(page["quietFeed"]["degradedSources"], json!(["bus"]));
    assert!(items(&page).iter().any(|e| e["payload"] == *silent));
    assert_eq!(
        isolated
            .call("project.bot.readQuietItemDetail", scope(turn))
            .await,
        detail
    );
    let file = home
        .path()
        .join("conversations")
        .join(format!("{child}.jsonl"));
    let text = std::fs::read_to_string(&file).unwrap();
    let modified = text.replace("bot_bus_mail", "forged_source");
    assert_ne!(text, modified);
    std::fs::write(&file, &modified).unwrap();
    let damaged = isolated.read(&id, json!({})).await;
    assert!(
        damaged["quietFeed"]["degradedSources"]
            .as_array()
            .unwrap()
            .contains(&json!("turns")),
        "{damaged}"
    );
    assert!(
        !items(&damaged)
            .iter()
            .any(|e| e["payload"]["turnId"] == turn)
    );
    assert_eq!(
        isolated
            .call("project.bot.readQuietItemDetail", scope(turn))
            .await["code"],
        "NOT_FOUND"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), modified);
    isolated.stop().await;
}

fn wake(id: &str, at: &str) -> Value {
    json!({"id":id,"turnId":id,"role":"assistant","kind":"agent_turn","turnKind":"wake","meta":{"replyCommittedId":"silent"},"createdAt":at,"content":""})
}

#[tokio::test]
async fn adjacent_pages_partition_the_boundary_and_only_tail_has_live_waits() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut core = Core::start(home.path()).await;
    let host = core.engine.project_host.host();
    let (id, _) = bind(host, root.path(), "pages");
    let mut users = vec![];
    let mut silent = vec![];
    for n in 0..4 {
        let at = format!("2026-01-01T00:00:0{n}.000Z");
        users.push(append(
            host,
            &id,
            json!({"id":format!("u{n}"),"kind":"user_input","role":"user","content":format!("question {n}"),"createdAt":at}),
        ));
        silent.push(format!(
            "turn:{}",
            append(host, &id, wake(&format!("s{n}"), &at))
        ));
    }
    dispatch(home.path(), &id);
    let tail = core.read(&id, json!({"limit":2})).await;
    assert_eq!(tail["messages"].as_array().unwrap().len(), 2, "{tail}");
    let before = &tail["messages"][0]["id"];
    assert_eq!(before, &users[2]);
    let history = core.read(&id, json!({"limit":10,"before":before})).await;
    assert_eq!(history["quietFeed"]["activeWaits"], json!([]));
    assert_eq!(
        tail["quietFeed"]["activeWaits"].as_array().unwrap().len(),
        1
    );
    let ids = |p: &Value| {
        items(p)
            .iter()
            .map(|i| i["id"].as_str().unwrap().to_owned())
            .collect::<BTreeSet<_>>()
    };
    let (a, b) = (ids(&history), ids(&tail));
    assert_eq!(a.len(), items(&history).len());
    assert_eq!(b.len(), items(&tail).len());
    assert!(a.is_disjoint(&b));
    assert!(b.contains(&silent[2]));
    let settlement = items(&tail)
        .iter()
        .chain(items(&history))
        .find(|v| v["payload"]["kind"] == "worker_delivery")
        .unwrap();
    assert_eq!(settlement["payload"]["sessionId"], "worker504");
    let activity = settlement["id"].as_str().unwrap();
    assert!(activity.starts_with("activity:"));
    assert_eq!(
        a.union(&b).cloned().collect::<BTreeSet<_>>(),
        [
            silent[0].as_str(),
            &silent[1],
            &silent[2],
            &silent[3],
            "activity:run_dispatched",
            activity
        ]
        .map(String::from)
        .into()
    );
}

#[tokio::test]
async fn corrupt_bus_preserves_messages_turns_matters_and_waits() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut core = Core::start(home.path()).await;
    let host = core.engine.project_host.host();
    let (id, _) = bind(host, root.path(), "degraded");
    let at = now_iso();
    append(
        host,
        &id,
        json!({"id":"q","role":"user","kind":"user_input","content":"progress","createdAt":at}),
    );
    append(host, &id, wake("w", &at));
    fire(home.path(), dispatch(home.path(), &id));
    let baseline = core.read(&id, json!({})).await;
    assert_eq!(
        kinds(&baseline),
        [
            "silent_turn",
            "worker_handoff",
            "worker_delivery",
            "event_wait_settled"
        ]
    );
    let path = home.path().join("coordination/bot-bus.sqlite");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"not a sqlite database").unwrap();
    let degraded = core
        .read(
            &id,
            json!({"quietFeedVersion":baseline["quietFeed"]["feedVersion"]}),
        )
        .await;
    assert_eq!(degraded["messages"][0]["content"], "progress");
    assert_eq!(degraded["messages"], baseline["messages"]);
    assert_eq!(items(&degraded), items(&baseline));
    assert_eq!(degraded["quietFeed"]["degradedSources"], json!(["bus"]));
    core.stop().await;
}
