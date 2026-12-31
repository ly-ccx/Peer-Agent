//! Real desktop RPC, logical queue and catalog router. Two local uncredentialed
//! model routes capture the actual encoder output; no external requests.
use super::*;
use std::fs;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scenario {
    Fits,
    Rejected,
    NormalCompaction,
    StillTooLarge,
    ProxyLimit,
    EncoderLimit,
    Partial,
    SummaryFails,
    StopDuringSummary,
    OriginalUnavailable,
    IncompleteSummary,
}

fn reply(scenario: Scenario, n: usize) -> (u16, String) {
    let too_long = || {
        (
            400,
            json!({"error":{"code":"context_length_exceeded"}}).to_string(),
        )
    };
    match (n, scenario) {
        (0, Scenario::EncoderLimit) => (200, sse_text(&"原始历史".repeat(2500))),
        (0, _) => (200, sse_text(&format!("{}\n路线 B：保留所有关节。", "原始历史".repeat(1600)))),
        (1, Scenario::Fits) => (200, sse_text("Direct answer")),
        (2.., Scenario::Fits) => (200, sse_text("Further answer")),
        (1, Scenario::ProxyLimit) => (413, "maximum context length".into()),
        (1, Scenario::Partial) => (200, "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Started\"}}]}\n\ndata: {\"error\":{\"code\":\"context_length_exceeded\"}}\n\n".into()),
        (1, _) | (3, Scenario::StillTooLarge) => too_long(),
        (2, Scenario::IncompleteSummary) => (200, "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial summary\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n".into()),
        (2, Scenario::SummaryFails) => (500, "error".into()),
        (4, Scenario::NormalCompaction) => (200, sse_text("普通压缩已吸收交接摘要记号及 B 用户本轮记号。")),
        (2, _) => (200, sse_text("交接摘要记号，用户希望保留所有关节。")),
        _ => (200, sse_text("Target answer")),
    }
}

type Seen = Arc<Mutex<Vec<Value>>>;

async fn models(
    scenario: Scenario,
    seen: Seen,
    resume: Arc<tokio::sync::Notify>,
) -> ControlledMockServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let mut socket = BufReader::new(socket);
            let mut length = 0;
            loop {
                let mut line = String::new();
                if socket.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    length = v.trim().parse().unwrap();
                }
            }
            if length == 0 {
                continue;
            }
            let mut bytes = vec![0; length];
            socket.read_exact(&mut bytes).await.unwrap();
            let req: Value = serde_json::from_slice(&bytes).unwrap();
            let n = {
                let mut capture = seen.lock().unwrap();
                capture.push(req);
                capture.len() - 1
            };
            if n == 2 && scenario == Scenario::StopDuringSummary {
                resume.notified().await;
            }
            let (status, body) = reply(scenario, n);
            let mime = if status == 200 {
                "text/event-stream"
            } else {
                "application/json"
            };
            let resp = format!(
                "HTTP/1.1 {status} Result\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(resp.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    ControlledMockServer {
        endpoint,
        _task: task,
    }
}

async fn settle(home: &Path, id: &str, seen: &Seen) -> String {
    let mut last = String::new();
    timeout(Duration::from_secs(25), async {
        loop {
            last = MatterKernelV10::open_live_readonly(home).unwrap().db_ref().query_row(
                "SELECT state||':'||coalesce(failure_cause_code,'') FROM turn_attempts WHERE input_id=? ORDER BY updated_at DESC LIMIT 1",
                [id],|r|r.get::<_,String>(0)).unwrap_or_default();
            if ["answered:", "failed:", "effect_unknown:", "cancelled:"].iter().any(|s|last.starts_with(s)){
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }).await.unwrap_or_else(|_| panic!("no terminal receipt for {id}, last {last}, {} calls",seen.lock().unwrap().len()));
    last
}

async fn run(scenario: Scenario) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let ws_dir = dir.path().join("project");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&ws_dir).unwrap();
    let seen = Seen::default();
    let resume = Arc::new(tokio::sync::Notify::new());
    let server = models(scenario, seen.clone(), resume.clone()).await;
    let engine = start_with_config(CoreServerConfig::new("0.2.0-rc.1-test", home.clone()));
    let (ws, bot, logical) = setup_workspace(&home, &ws_dir, &engine);
    fs::write(home.join("llm-providers.json"),json!({
        "version":2,
        "channels":[{"id":"local","provider":"openai","channelId":"ollama","authMethod":"api_key","baseUrl":server.endpoint}],
        "models":[
            {"id":"original-entry","model":"original","groupId":"local","isDefault":true,"enabled":true,"contextWindow":128000},
            {"id":"target-entry","model":"target","groupId":"local","enabled":true,"contextWindow":match scenario {Scenario::Fits=>128000, Scenario::Rejected=>96000,_=>32000}}
        ]
    }).to_string()).unwrap();
    let mut state = String::new();
    let mut inputs = vec![
        ("original", "original", "问题甲"),
        ("target", "target", "B 用户本轮记号"),
    ];
    if matches!(
        scenario,
        Scenario::Fits | Scenario::Rejected | Scenario::NormalCompaction
    ) {
        inputs.extend([
            ("target", "followup", "追问丙"),
            ("original", "return", "追问丁"),
        ]);
    }
    for (model, id, user) in inputs {
        let runtime =
            json!({"kind":"peer","instanceId":"peer-builtin","model":format!("local::{model}")});
        let (mut client, conn) = connect_scheduler_client(&engine).await;
        let directory = scheduler_request(
            &mut client,
            2,
            "classic.llm.providers.readForEdit",
            json!({}),
        )
        .await;
        let entry = format!("{model}-entry");
        let expected = &directory["result"]["conditions"][&entry]["complete"];
        assert!(expected.is_string(), "{directory}");
        let selected = scheduler_request(
            &mut client,
            3,
            "project.conversation.setRuntime",
            json!({
                "workspaceId":ws,"conversationId":logical,"runtimeBinding":runtime,
                "selection":{"id":entry,"groupId":"local","expected":expected}
            }),
        )
        .await;
        assert_eq!(selected["result"]["ok"], true, "{selected}");
        if id == "target" && scenario == Scenario::OriginalUnavailable {
            let file = home.join("llm-providers.json");
            let mut config: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            config["models"][0]["enabled"] = json!(false);
            config["models"][0]["isDefault"] = json!(false);
            config["models"][1]["isDefault"] = json!(true);
            fs::write(&file, config.to_string()).unwrap();
        }
        let result = scheduler_request(
            &mut client,
            4,
            "project.bot.submitInput",
            json!({
                "workspaceId":ws,"registrationId":bot,"conversationId":logical,
                "inputId": id,"text":user,"surface":"desktop","runtimeOverride":runtime
            }),
        )
        .await;
        assert_eq!(result["result"]["ok"], true, "{result}");
        if id == "target" && scenario == Scenario::StopDuringSummary {
            timeout(Duration::from_secs(10), async {
                while seen.lock().unwrap().len() < 3 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let turn_id = engine
                .project_host
                .host
                .runner()
                .activity_for(&ws)
                .unwrap()
                .turn_id;
            let stopped = scheduler_request(
                &mut client,
                5,
                "project.bot.stopResponse",
                json!({"workspaceId":ws,"turnId":turn_id}),
            )
            .await;
            assert_eq!(stopped["result"]["ok"], true, "{stopped}");
            resume.notify_one();
        }
        state = settle(&home, id, &seen).await;
        drop(client);
        let _ = conn.await;
        if id != "target"
            || matches!(
                scenario,
                Scenario::Fits | Scenario::Rejected | Scenario::NormalCompaction
            )
        {
            assert_eq!(
                state,
                "answered:",
                "{id}, calls {}",
                seen.lock().unwrap().len()
            );
        }
    }
    if scenario == Scenario::StopDuringSummary {
        assert!(state.starts_with("cancelled:"), "{state}");
    } else if state != "answered:" {
        let k = MatterKernelV10::open_live_readonly(&home).unwrap();
        let input_ref: String = k
            .db_ref()
            .query_row(
                "SELECT input_ref FROM input_admissions WHERE input_id='target'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let snap = k.interaction_snapshot(&ws, &bot, &logical, None).unwrap();
        let issues = snap.handoff_issues(&[("target", &input_ref)]).unwrap();
        let (diagnostic, issue) = issues
            .get(&input_ref)
            .unwrap_or_else(|| panic!("missing issue in {scenario:?}"));
        assert!(!diagnostic.is_empty());
        assert_eq!(
            issue.code(),
            match scenario {
                Scenario::EncoderLimit => "handoff_transport_limit",
                Scenario::OriginalUnavailable => "handoff_source_unavailable",
                Scenario::SummaryFails | Scenario::IncompleteSummary => "handoff_summary_failed",
                Scenario::StillTooLarge => "handoff_summary_too_large",
                _ => "handoff_target_unconfirmed",
            }
        );
        assert!(
            snap.handoff_issues(&[("original", &input_ref)])
                .unwrap()
                .is_empty()
        );
    }
    shutdown_engine(&engine).await;
    server._task.abort();
    let calls = seen.lock().unwrap();
    let models: Vec<_> = calls
        .iter()
        .map(|req| req["model"].as_str().unwrap())
        .collect();
    let routes: &[&str] = match scenario {
        Scenario::EncoderLimit => &["original"],
        Scenario::Fits => &["original", "target", "target", "original"],
        Scenario::Rejected => &[
            "original", "target", "original", "target", "target", "original",
        ],
        Scenario::NormalCompaction => &[
            "original", "target", "original", "target", "target", "target", "original",
        ],
        Scenario::ProxyLimit | Scenario::Partial | Scenario::OriginalUnavailable => {
            &["original", "target"]
        }
        Scenario::SummaryFails | Scenario::IncompleteSummary | Scenario::StopDuringSummary => {
            &["original", "target", "original"]
        }
        Scenario::StillTooLarge => &["original", "target", "original", "target"],
    };
    assert_eq!(models, routes, "{scenario:?}: {state}");
    if scenario == Scenario::EncoderLimit {
        assert!(state.starts_with("failed:"), "{state}");
        return;
    }
    let full = calls[1]["messages"].to_string();
    assert_eq!(
        full.matches("路线 B：保留所有关节。").count(),
        1,
        "{scenario:?}"
    );
    assert_eq!(full.matches("原始历史").count(), 1600);
    assert_eq!(full.matches("用户本轮记号").count(), 1);
    assert!(!full.contains("交接摘要记号"));
    if let Some(summary) = calls.get(2).filter(|_| scenario != Scenario::Fits) {
        assert!(
            summary
                .get("tools")
                .is_none_or(|v| v.as_array().unwrap().is_empty())
        );
        let summary = summary["messages"].to_string();
        assert!(summary.contains("路线 B：保留所有关节。"));
        assert!(!summary.contains("用户本轮记号"));
    }
    if let Some(rebuilt) = calls.get(3).filter(|_| scenario != Scenario::Fits) {
        let rebuilt = rebuilt["messages"].to_string();
        assert!(!rebuilt.contains("原始历史"));
        assert_eq!(rebuilt.matches("交接摘要记号").count(), 1);
        assert_eq!(rebuilt.matches("用户本轮记号").count(), 1);
    }
    assert_eq!(
        calls[0]["messages"].to_string().matches("问题甲").count(),
        1
    );
    if scenario == Scenario::NormalCompaction {
        let next = calls[4]["messages"].to_string();
        assert!(next.contains("交接摘要记号") && next.contains("用户本轮记号"));
        assert!(!next.contains("原始历史") && !next.contains("追问丙"));
    }
    if matches!(
        scenario,
        Scenario::Fits | Scenario::Rejected | Scenario::NormalCompaction
    ) {
        assert_eq!(state, "answered:");
        let prefix = if scenario == Scenario::Fits {
            "路线 B：保留所有关节。"
        } else {
            "交接摘要记号"
        };
        for (i, next) in calls[calls.len() - 2..].iter().enumerate() {
            let sent = next["messages"].to_string();
            assert_eq!(
                sent.matches(prefix).count(),
                1,
                "{scenario:?} followup {i} lost prior context"
            );
            assert_eq!(
                sent.matches("用户本轮记号").count(),
                1,
                "{scenario:?} followup {i} prior question"
            );
            assert_eq!(
                sent.matches("追问丙").count(),
                1,
                "{scenario:?} followup {i}"
            );
            assert_eq!(sent.matches("追问丁").count(), i);
            if scenario != Scenario::Fits {
                assert!(!sent.contains("原始历史"));
            }
        }
    } else {
        assert!(!state.starts_with("answered"), "{state}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn handoff_followed_by_a_separate_ordinary_turns_compaction() {
    run(Scenario::NormalCompaction).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn handoff_direct_when_capacity_is_unknown() {
    run(Scenario::Fits).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn handoff_only_source_compresses_then_target_receives_current_input_once() {
    run(Scenario::Rejected).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn handoff_no_replay_on_transport_or_partial_execution() {
    for scenario in [Scenario::ProxyLimit, Scenario::Partial] {
        run(scenario).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn handoff_no_second_compaction_on_persistent_overflow_or_source_failure() {
    for scenario in [Scenario::StillTooLarge, Scenario::SummaryFails] {
        run(scenario).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn handoff_stopping_during_summary_never_sends_the_target_again() {
    run(Scenario::StopDuringSummary).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn handoff_does_not_accept_a_partial_source_summary_or_another_model() {
    for scenario in [Scenario::IncompleteSummary, Scenario::OriginalUnavailable] {
        run(scenario).await;
    }
}

#[test]
fn handoff_blocks_oversize_wire_body_without_compression() {
    // The request limit belongs to the test process. Never alter a running
    // server's environment or affect unrelated parallel RPC tests.
    if std::env::var_os("PEER_HANDOFF_LIMIT_CHILD").is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().expect("test name"),
                "--nocapture",
            ])
            .env("PEER_HANDOFF_LIMIT_CHILD", "1")
            .env("PEER_NATIVE_TEST_REQUEST_LIMIT_BYTES", "85000")
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
            "{child:?}"
        );
        return;
    }
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()
        .unwrap()
        .block_on(run(Scenario::EncoderLimit));
}
