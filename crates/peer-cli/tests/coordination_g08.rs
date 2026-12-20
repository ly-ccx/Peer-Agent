//! ADR 143 G08: Desktop RPC, the native CLI process, and the TUI reducer
//! consume the same persisted Core snapshot.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use peer_cli::bots::session::tui_page;
use peer_core_rpc::{CoreServerConfig, PROTOCOL_VERSION, serve_io};
use peer_project_agent::NativeProjectHost;
use peer_protocol::{
    CoordinationDecisionAction, CoordinationEscalationReason, CoordinationExchangeItem,
    CoordinationLogPage, EscalateWorkerQuestion, ParentNoticePayload, ParentQuestionPayload,
    SubmitCoordinationDecision,
};
use peer_runtime::{
    CancellationToken,
    coordination::NativeCoordinationReducer,
    parent_coordination::{
        erasure::{ERASED_BODY, redact_archive},
        journal::{
            Binding, Command as Journal, DispatchSource, NativeGate, NativeGateKind, Transaction,
        },
    },
};
use peer_store::{AcquireLease, CoordinationStore, HostIdentity, HostLeaseStore, HostSurface};
use peer_tui::coordination::{CoordinationInput, CoordinationResponse, CoordinationState};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

const SESSION: &str = "coordination-g08-session";
const PLAN: &str = "coordination-g08-plan";
const TIME: &str = "2026-11-30T12:00:00.000Z";
const HIGH: u64 = u64::MAX - 1;
const STRIDE_START: u64 = HIGH - 30;

struct Fixture {
    _root: tempfile::TempDir,
    home: PathBuf,
    workspace: String,
    other: String,
    request: String,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let work_dir = root.path().join("work");
        let other_dir = root.path().join("other");
        fs::create_dir(&work_dir).unwrap();
        fs::create_dir(&other_dir).unwrap();
        fs::write(work_dir.join("review.txt"), "review fixture").unwrap();
        let host = NativeProjectHost::new(&home, peer_cli::VERSION.trim(), Some(2)).unwrap();
        let (entry, bot) = host.bind_workspace(&work_dir, Some("G08 fixture")).unwrap();
        let (other, _) = host
            .bind_workspace(&other_dir, Some("Other fixture"))
            .unwrap();
        let workspace = entry.workspace_id;
        let parent = bot.agent_conversation_id.unwrap();
        host.ensure_lease(&workspace).unwrap();
        let worker = host
            .conversations()
            .create(
                &peer_store::NewConversation {
                    title: "G08 Worker",
                    workspace_path: work_dir.to_str(),
                    mode: "chat",
                    created_at: TIME,
                },
                None,
            )
            .unwrap();
        let worker = worker["id"].as_str().unwrap();
        host.supervisor()
            .save_plan_json(&json!({
                "planId":PLAN,"conversationId":worker,"title":"Review output format",
                "targetWorkspacePath":work_dir,"status":"accepted","updatedAt":TIME,
                "delegationOrigin":{"phase":"running","workspaceId":workspace,
                    "parentConversationId":parent,"sessionId":SESSION,"workerConversationId":worker,
                    "followUpEpoch":0,"executionGeneration":"epoch-0","depth":1,"readOnly":true},
                "runner":{"status":"blocked","blockedReason":"waiting_parent_agent"},
            }))
            .unwrap();
        let binding = Binding {
            workspace_id: workspace.clone(),
            parent_conversation_id: parent,
            session_id: SESSION.into(),
            follow_up_epoch: 0,
            execution_epoch: "epoch-0".into(),
            goal_revision: 0,
            plan_id: PLAN.into(),
            worker_conversation_id: worker.into(),
            matter_id: None,
            target_conversation_id: None,
        };
        let append = |command| {
            host.coordination()
                .append_event(
                    &workspace,
                    Transaction {
                        binding: binding.clone(),
                        at: TIME.into(),
                        now_ms: peer_project_agent::parse_iso_ms(TIME).unwrap(),
                        command,
                    }
                    .event(),
                )
                .unwrap()
                .state
        };
        let notice = |call_id: &str, summary: &str| {
            Journal::Notice {
            call_id: call_id.into(),
            payload: serde_json::from_value::<ParentNoticePayload>(json!({
                "kind":"advisory_blocker","summary":summary,"needsParentAction":true,
                "detail":"Progress checkpoint", "artifactRefs":[{"kind":"workspace_path","path":"review.txt"}],
            })).unwrap(),
        }
        };
        append(notice("old-notice", "Historical text to erase"));
        let state = append(notice("live-notice", "Check the second source"));
        let notice_id = state["agentMessages"]
            .as_object()
            .unwrap()
            .iter()
            .find(|(_, row)| row["callId"] == "live-notice")
            .unwrap()
            .0
            .clone();
        append(Journal::RecordDispatch {
            source: DispatchSource::Notice(notice_id),
            helper_session_id: "helper-review".into(),
            summary: "Confirm the independent source".into(),
        });

        let question = |call_id: &str, prompt: &str| {
            let state = append(Journal::Question {
                call_id: call_id.into(),
                legacy_request_id: None,
                payload: serde_json::from_value::<ParentQuestionPayload>(json!({
                    "kind":"decision","question":prompt,"context":"The report can be shortened.",
                    "options":[
                        {"id":"brief","label":"Brief","summary":"One paragraph","recommended":true},
                        {"id":"full","label":"Full","summary":"Include the appendix"}
                    ],
                }))
                .unwrap(),
                checkpoint_ref: "g08-checkpoint".into(),
                max_rounds: 6,
                answer_observed_without_progress: false,
            });
            state["agentRequests"]
                .as_object()
                .unwrap()
                .iter()
                .find(|(_, row)| row["callId"] == call_id)
                .unwrap()
                .0
                .clone()
        };
        let escalation = |request_id: &str| EscalateWorkerQuestion {
            request_id: Some(request_id.into()),
            source_notice_id: None,
            expected_revision: 1,
            reason: CoordinationEscalationReason::ProductAmbiguity,
            parent_rationale: "The format affects the delivery contract.".into(),
            recommended_option_id: Some("brief".into()),
            question: None,
            options: None,
        };

        let answered = question("q-parent", "Which source comes first?");
        append(Journal::Answer {
            request_id: answered,
            expected_revision: 1,
            receipt_id: None,
            chosen_option_id: None,
            text: "Use the independent source first.".into(),
            attachments: vec![],
        });
        let covered = question("q-covered", "Approve opening the appendix?");
        append(Journal::LinkNativeGate {
            input: escalation(&covered),
            gate: NativeGate {
                gate_id: "native-approval-g08".into(),
                gate_kind: NativeGateKind::Approval,
            },
        });
        append(Journal::Close {
            request_id: covered,
            expected_revision: 2,
            reason: "native_gate_resolved".into(),
        });

        for seq in 1..=18 {
            append(Journal::RecordSteer {
                steer_seq: seq,
                message_id: format!("steer-{seq}"),
                text: format!("Keep review scope {seq}"),
            });
        }

        let decided = question("q-user-answered", "Choose the first draft format.");
        append(Journal::Escalate {
            input: escalation(&decided),
        });
        append(Journal::UserDecision {
            input: SubmitCoordinationDecision {
                workspace_id: workspace.clone(),
                request_id: decided.clone(),
                expected_revision: 2,
                chosen_option_id: Some("brief".into()),
                free_text: None,
                action_kind: CoordinationDecisionAction::Answer,
                actor_ref: "user:local".into(),
                input_id: "g08-historic-decision".into(),
            },
        });
        append(Journal::Answer {
            request_id: decided.clone(),
            expected_revision: 3,
            receipt_id: Some(format!("{decided}-receipt-2")),
            chosen_option_id: Some("brief".into()),
            text: "The user selected Brief.".into(),
            attachments: vec![],
        });
        let request = question("q-user-open", "Which format should the final report use?");
        append(Journal::Escalate {
            input: escalation(&request),
        });
        host.close();

        freeze_checkpoint(&home, &workspace);
        Self {
            _root: root,
            home,
            workspace,
            other: other.workspace_id,
            request,
        }
    }

    fn show(&self, args: &[&str]) -> Output {
        self.peer()
            .args(["bots", "session", "show", SESSION])
            .args(args)
            .output()
            .unwrap()
    }

    fn peer(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_peer-native"));
        command.env("PEER_AGENT_HOME", &self.home);
        command
    }

    fn query(&self) -> Value {
        json!({"workspaceId": self.workspace, "sessionId": SESSION})
    }
}

fn freeze_checkpoint(home: &Path, workspace: &str) {
    let owner =
        HostIdentity::new("g08-freeze", HostSurface::Tui, std::process::id(), "test").unwrap();
    let now = peer_project_agent::parse_iso_ms(&peer_project_agent::now_iso()).unwrap();
    let AcquireLease::Acquired { token, .. } = HostLeaseStore::new(home)
        .acquire(workspace, &owner, now)
        .unwrap()
    else {
        panic!("fixture lease unexpectedly held");
    };
    let mut store = CoordinationStore::new(token);
    let sessions = [SESSION.to_owned()];
    // Seed a historical, partially erased checkpoint near u64::MAX without
    // synthesizing live model executions or changing the Core's storage rules.
    // Real Core storage publishes/replays it and builds the normal read model.
    store
        .stage_erasure(
            &sessions,
            &NativeCoordinationReducer,
            |state, generation| {
                let items = state["parentCoordination"]["items"]
                    .as_object_mut()
                    .unwrap();
                assert_eq!(items.len(), 31);
                let mut historical = std::mem::take(items).into_values().collect::<Vec<_>>();
                historical.sort_unstable_by_key(|item| {
                    item["seq"].as_str().unwrap().parse::<u64>().unwrap()
                });
                assert!(redact_archive(&mut historical[0], &sessions, generation));
                for (index, mut item) in historical.into_iter().enumerate() {
                    let seq = (STRIDE_START + index as u64).to_string();
                    item["seq"] = json!(seq);
                    items.insert(seq, item);
                }
                state["parentCoordination"]["highWatermark"] = json!(HIGH.to_string());
            },
        )
        .unwrap();
    let frozen = store.publish_erasure(&NativeCoordinationReducer).unwrap();
    store.finish_erasure(&frozen.generation).unwrap();
    store.into_lease().release().unwrap();
    let host = NativeProjectHost::new(home, peer_cli::VERSION.trim(), Some(2)).unwrap();
    host.ensure_lease(workspace).unwrap();
    host.coordination().ensure_snapshot(workspace).unwrap();
    host.close();
}

struct Rpc {
    channel: BufReader<DuplexStream>,
    id: u32,
}

impl Rpc {
    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        tokio::time::timeout(Duration::from_secs(15), async {
            let envelope = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
            self.channel
                .write_all(format!("{envelope}\n").as_bytes())
                .await
                .unwrap();
            let mut line = String::new();
            loop {
                assert_ne!(self.channel.read_line(&mut line).await.unwrap(), 0);
                let value: Value = serde_json::from_str(&line).unwrap();
                if value["id"] == id {
                    assert!(value.get("error").is_none(), "{value}");
                    return value["result"].clone();
                }
                line.clear();
            }
        })
        .await
        .expect("Core RPC response timeout")
    }
}

fn successful(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn load(input: CoordinationInput) -> peer_tui::coordination::CoordinationRequest {
    let CoordinationInput::Load(request) = input else {
        panic!("expected a coordination query");
    };
    request
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[tokio::test]
async fn g08_desktop_rpc_native_cli_and_tui_use_the_same_frozen_snapshot() {
    let fixture = Fixture::new();
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (reader, writer) = tokio::io::split(server);
    let config = CoreServerConfig::new(peer_cli::VERSION.trim(), fixture.home.clone());
    let server = tokio::spawn(serve_io(reader, writer, config, CancellationToken::new()));
    let mut rpc = Rpc {
        channel: BufReader::new(client),
        id: 0,
    };
    rpc.call(
        "core.initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "client":{"name":"desktop-g08-fixture","version":peer_cli::VERSION.trim()},
        }),
    )
    .await;

    let desktop_session = rpc
        .call("project.bot.getSession", json!({"sessionId":SESSION}))
        .await;
    assert_eq!(
        desktop_session["session"]["needsYouReason"], "coordination_decision",
        "{desktop_session}"
    );
    assert_eq!(
        desktop_session["session"]["nextAction"],
        "submit_coordination_decision"
    );
    let decision = desktop_session["session"]["coordinationDecision"].clone();
    assert_eq!(decision["requestId"], fixture.request);
    assert_eq!(decision["options"][0]["recommended"], true);
    let newest = rpc
        .call("project.session.coordination_log", fixture.query())
        .await;
    let cursor = newest["nextCursor"]
        .as_str()
        .expect("first page must have an older cursor");
    let mut more = fixture.query();
    more["beforeCursor"] = json!(cursor);
    let older = rpc.call("project.session.coordination_log", more).await;

    let cli_newest_out = fixture.show(&["--coordination", "--json"]);
    let cli_older_out = fixture.show(&[
        "--coordination",
        "--json",
        "--before-cursor",
        cursor,
        "--limit",
        "20",
    ]);
    let cli_newest = successful(&cli_newest_out);
    let cli_older = successful(&cli_older_out);
    for (cli, desktop) in [(&cli_newest, &newest), (&cli_older, &older)] {
        assert_eq!(cli["coordinationLog"], *desktop);
        assert_eq!(cli["session"], desktop_session["session"]);
    }
    assert_eq!(newest["highWatermark"], HIGH.to_string());
    assert_eq!(older["highWatermark"], newest["highWatermark"]);
    assert!(older.get("nextCursor").is_none());

    let mut tui = CoordinationState::<CoordinationExchangeItem, Value>::default();
    let enter = tui.select(&fixture.workspace, SESSION).unwrap();
    assert!(tui.apply(
        &enter,
        CoordinationResponse {
            page: None,
            decision: Ok(Some(decision.clone()))
        }
    ));
    assert!(!tui.is_expanded());
    assert_eq!(tui.items().count(), 0);
    let expand = load(tui.handle_key(key(KeyCode::F(5)), true));
    assert!(expand.before_cursor.is_none());
    let apply_page = |tui: &mut CoordinationState<_, _>, request, wire: Value| {
        let page = serde_json::from_value::<CoordinationLogPage>(wire).unwrap();
        assert!(tui.apply(
            request,
            CoordinationResponse {
                page: Some(Ok(tui_page(page))),
                decision: Ok(Some(decision.clone()))
            }
        ));
    };
    apply_page(&mut tui, &expand, newest.clone());
    assert_eq!(tui.next_cursor(), Some(cursor));
    assert_eq!(tui.high_watermark(), newest["highWatermark"].as_str());
    assert_eq!(json!(tui.items().collect::<Vec<_>>()), newest["items"]);
    assert_eq!(tui.items().count(), 20);
    let older_request = load(tui.handle_key(key(KeyCode::PageUp), true));
    assert_eq!(older_request.before_cursor.as_deref(), Some(cursor));
    apply_page(&mut tui, &older_request, older.clone());
    assert_eq!(tui.next_cursor(), None);
    assert_eq!(tui.high_watermark(), older["highWatermark"].as_str());
    assert_eq!(tui.decision(), Some(&decision));

    let mut expected = older["items"].as_array().unwrap().clone();
    expected.extend(newest["items"].as_array().unwrap().iter().cloned());
    let rows = tui.items().collect::<Vec<_>>();
    assert_eq!(json!(rows), json!(expected));
    assert_eq!(rows.len(), 31);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row.seq, (STRIDE_START + index as u64).to_string());
        assert_eq!(row.occurred_at, TIME);
    }
    assert_eq!(rows[0].summary, ERASED_BODY);
    assert_eq!(rows[0].erased, Some(true));
    assert!(rows[0].detail.is_none() && rows[0].artifact_refs.is_empty());
    assert_eq!(
        rows.iter()
            .map(|row| json!(row.kind).as_str().unwrap().to_owned())
            .collect::<BTreeSet<_>>(),
        [
            "notice",
            "question",
            "parent_answer",
            "parent_steer",
            "parent_dispatch",
            "escalated",
            "user_decision"
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );
    assert!(rows.iter().any(|row| {
        row.disposition.as_deref() == Some("covered_by_native_gate")
            && row
                .related_item_ids
                .iter()
                .any(|id| id == "native-approval-g08")
    }));
    assert!(rows[1].artifact_refs.len() == 1, "{:?}", rows[1]);

    let tampered = format!("{cursor}broken");
    let mut invalid_cursor = fixture.query();
    invalid_cursor["beforeCursor"] = json!(tampered);
    let out_of_scope = json!({"workspaceId":fixture.other,"sessionId":SESSION});
    for (params, args, code) in [
        (
            invalid_cursor,
            vec!["--before-cursor", tampered.as_str()],
            "coordination_cursor_invalid",
        ),
        (
            out_of_scope,
            vec!["--workspace", fixture.other.as_str()],
            "out_of_scope",
        ),
    ] {
        let rpc_error = rpc.call("project.session.coordination_log", params).await;
        let mut full = vec!["--coordination", "--json"];
        full.extend(args);
        let output = fixture.show(&full);
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            rpc_error
        );
        assert_eq!(rpc_error["code"], code);
    }
    let missing = fixture
        .peer()
        .args([
            "bots",
            "session",
            "show",
            "missing-session",
            "--coordination",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<Value>(&missing.stdout).unwrap(),
        rpc.call(
            "project.bot.getSession",
            json!({"sessionId":"missing-session"})
        )
        .await
    );
    let epoch_none = fixture.show(&["--coordination", "--follow-up-epoch", "1"]);
    assert!(epoch_none.status.success());
    assert!(String::from_utf8_lossy(&epoch_none.stdout).contains("No coordination records."));
    let epoch_all = successful(&fixture.show(&[
        "--coordination",
        "--follow-up-epoch=0",
        "--limit=50",
        "--json",
    ]));
    assert_eq!(epoch_all["coordinationLog"]["items"], json!(expected));
    assert!(epoch_all["coordinationLog"].get("nextCursor").is_none());

    let show_only = successful(&fixture.show(&["--json"]));
    assert_eq!(show_only, desktop_session);

    let human = fixture.show(&["--coordination", "--limit", "2"]);
    let human_text = String::from_utf8_lossy(&human.stdout);
    for wanted in [
        "Coordination Log",
        "Coordination decision required",
        "recommended",
        "Disposition",
        "Older records:",
        "--before-cursor",
        "--limit 2",
    ] {
        assert!(human_text.contains(wanted), "{human_text}");
    }
    let human_older = fixture.show(&["--coordination", "--before-cursor", cursor]);
    let older_text = String::from_utf8_lossy(&human_older.stdout);
    assert!(older_text.contains(ERASED_BODY));
    assert!(older_text.contains("Artifact: review.txt"));
    let invalid_human = fixture.show(&["--coordination", "--before-cursor", &tampered]);
    assert_eq!(invalid_human.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&invalid_human.stderr)
            .contains("--coordination without --before-cursor")
    );

    if let Some(root) = std::env::var_os("PEER_NATIVE_P3_EVIDENCE_ROOT") {
        let root = PathBuf::from(root).join("adr143-g08");
        fs::create_dir_all(&root).unwrap();
        for (file, bytes) in [
            ("human.txt", human.stdout.as_slice()),
            ("human-older.txt", human_older.stdout.as_slice()),
            ("cli-latest.json", cli_newest_out.stdout.as_slice()),
            ("cli-older.json", cli_older_out.stdout.as_slice()),
        ] {
            fs::write(root.join(file), bytes).unwrap();
        }
    }

    // Mutate only after the three read paths have been compared on the frozen root.
    let decide = |revision| {
        fixture
            .peer()
            .env("PEER_STANDALONE", "1")
            .args([
                "bots",
                "session",
                "decide",
                SESSION,
                "--request-id",
                &fixture.request,
                "--revision",
                revision,
                "--option",
                "brief",
                "--json",
            ])
            .output()
            .unwrap()
    };
    let stale = decide("1");
    assert_eq!(stale.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<Value>(&stale.stdout).unwrap()["code"],
        "coordination_request_stale"
    );
    let response = successful(&decide("2"));
    assert_eq!(response["receipt"]["chosenOption"]["id"], "brief");
    let after = rpc
        .call("project.session.coordination_log", fixture.query())
        .await;
    assert_eq!(after["highWatermark"], u64::MAX.to_string());
    assert_eq!(after["items"][19]["kind"], "user_decision");
    let after_session = rpc
        .call("project.bot.getSession", json!({"sessionId":SESSION}))
        .await;
    assert!(
        after_session["session"]
            .get("coordinationDecision")
            .is_none()
    );
    drop(rpc);
    tokio::time::timeout(Duration::from_secs(15), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
