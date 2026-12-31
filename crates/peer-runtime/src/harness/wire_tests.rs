mod handoff;
use super::{
    CodexAppServerHarness, CodexObservation as Event, CodexOperation as Op, CodexTurnFailure,
    CodexWorkKind, HarnessRuntime,
};
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

fn install(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let exe = dir.join(name);
    fs::write(&exe, contents).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    exe
}
fn identity(kind: RuntimeKind) -> RuntimeFrozenIdentity {
    RuntimeFrozenIdentity {
        control_fingerprint: None,
        fast_mode: None,
        run_runtime_kind: kind,
        runtime_instance_id: "local:fixture".into(),
        manifest_id: None,
        instance_config_fingerprint: None,
        model_provider_id: None,
        model: Some("fixture".into()),
        effort: None,
        profile_revision: None,
        account_scope: None,
        account_usage_revision: None,
        worktree_id: None,
        run_id: "run".into(),
        turn_id: "turn".into(),
        attempt_id: "attempt".into(),
    }
}
fn conversation(home: &Path) -> String {
    peer_store::ConversationStore::new(home)
        .create_with_model(
            &peer_store::NewConversation {
                title: "Fixture",
                workspace_path: None,
                mode: "chat",
                created_at: "2026-12-05T00:00:00Z",
            },
            None,
            None,
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}
#[test]
fn frozen_external_attempt_cannot_use_the_native_model() {
    assert!(super::RuntimeCatalog::native_driver(None).is_ok());
    let mut frozen = identity(RuntimeKind::Codex);
    assert!(super::RuntimeCatalog::native_driver(Some(&frozen)).is_err());
    frozen.run_runtime_kind = RuntimeKind::Peer;
    assert!(super::RuntimeCatalog::native_driver(Some(&frozen)).is_err());
    frozen.runtime_instance_id = "local:peer".into();
    assert!(super::RuntimeCatalog::native_driver(Some(&frozen)).is_ok());
}
#[tokio::test]
async fn codex_duplex_approval_steer_interrupt_and_unknown_effect() {
    let dir = tempfile::tempdir().unwrap();
    let scope = dir.path().canonicalize().unwrap();
    let exe = install(
        &scope,
        "codex",
        include_str!("../../tests/fixtures/harness-codex.py"),
    );
    for mode in ["normal", "disconnect"] {
        let conversation = conversation(&scope);
        let transcript = || {
            super::HarnessTranscript::new(
                &scope,
                &conversation,
                "bot",
                None,
                super::HarnessRole::Direct,
            )
        };
        let mut h = CodexAppServerHarness::connect(
            &super::cli_resolve::fixture_launch(&exe),
            &scope,
            &scope,
        )
        .await
        .unwrap();
        assert!(matches!(
            h.drive(Op::Open {
                model: Some("fixture".into()),
                resume: (mode == "disconnect").then(|| "t".into())
            })
            .await,
            Ok(Event::Thread { .. })
        ));
        let start = h
            .drive(Op::Start {
                identity: Box::new(identity(RuntimeKind::Codex)),
                transcript: Box::new(transcript()),
                input: mode.into(),
                images: Vec::new(),
            })
            .await;
        if mode == "disconnect" {
            assert_eq!(start, Err("runtime_attempt_effect_unknown"));
            assert_eq!(h.unresolved_attempt().unwrap().attempt_id, "attempt");
            assert_eq!(h.drive(Op::Next).await, Err("runtime_session_closed"));
            drop(h);
            let frozen = identity(RuntimeKind::Codex);
            assert_eq!(
                transcript().receipt(&frozen).unwrap().unwrap()["phase"],
                "dispatch"
            );
            assert_eq!(
                transcript().begin(&frozen, "t"),
                Err("runtime_attempt_previously_dispatched")
            );
            continue;
        }
        assert_eq!(start, Ok(Event::Turn("u".into())));
        assert_eq!(h.drive(Op::Steer("update".into())).await, Ok(Event::Ack));
        assert_eq!(
            h.drive(Op::Next).await,
            Ok(Event::Delta("candidate".into()))
        );
        assert_eq!(
            h.drive(Op::Next).await,
            Ok(Event::ReasoningSummaryDelta {
                item_id: "reason".into(),
                summary_index: 2,
                delta: "summary".into(),
            })
        );
        let Event::Usage(usage) = h.drive(Op::Next).await.unwrap() else {
            panic!("missing usage observation")
        };
        assert_eq!(usage["last"]["inputTokens"], 3);
        assert_eq!(usage["last"]["cachedInputTokens"], 2);
        assert_eq!(usage["last"]["outputTokens"], 1);
        assert_eq!(usage["total"]["totalTokens"], 34);
        assert!(matches!(h.drive(Op::Next).await, Ok(Event::RateLimits(_))));
        assert!(matches!(
            h.drive(Op::Next).await,
            Ok(Event::Item {
                completed: false,
                ..
            })
        ));
        let Event::Approval { ticket, .. } = h.drive(Op::Next).await.unwrap() else {
            panic!("missing approval")
        };
        assert_eq!(
            h.drive(Op::Decide {
                ticket,
                checkout: None,
                approval: Some(super::HarnessApproval::fixture())
            })
            .await,
            Ok(Event::Ack)
        );
        assert_eq!(
            h.drive(Op::Next).await,
            Ok(Event::WorkOutputDelta {
                item_id: "i".into(),
                kind: CodexWorkKind::Command,
                delta: "work".into(),
            })
        );
        assert!(matches!(
            h.drive(Op::Next).await,
            Ok(Event::Item {
                completed: true,
                ..
            })
        ));
        assert_eq!(h.drive(Op::Interrupt).await, Ok(Event::Ack));
        assert_eq!(
            h.drive(Op::Next).await,
            Ok(Event::Completed {
                usage: None,
                attempt: "attempt".into(),
                status: "interrupted".into(),
                failure: None,
            })
        );
        assert_eq!(h.drive(Op::Close).await, Ok(Event::Ack));
    }
}

#[tokio::test]
async fn codex_isolated_model_list_keeps_only_visible_models_and_shared_efforts() {
    let dir = tempfile::tempdir().unwrap();
    let scope = dir.path().canonicalize().unwrap();
    let exe = install(
        &scope,
        "codex",
        include_str!("../../tests/fixtures/harness-codex.py"),
    );
    let catalog = super::codex::handshake(&super::cli_resolve::fixture_launch(&exe), &scope)
        .await
        .unwrap();
    assert_eq!(catalog.models, ["codex-a", "codex-b"]);
    assert_eq!(catalog.shared_efforts, ["low", "medium", "high", "xhigh"]);
    let [a, b] = catalog.routing_models.as_slice() else {
        panic!("expected both visible routing models");
    };
    assert_eq!(a.id, "codex-a");
    assert_eq!(
        a.reasoning_effort_levels,
        ["low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(b.id, "codex-b");
    assert_eq!(
        b.reasoning_effort_levels,
        ["low", "medium", "high", "xhigh"]
    );
}

#[tokio::test]
async fn codex_resume_replaces_only_a_missing_rollout_and_checks_reviewer() {
    let dir = tempfile::tempdir().unwrap();
    let scope = dir.path().canonicalize().unwrap();
    let exe = install(
        &scope,
        "codex",
        include_str!("../../tests/fixtures/harness-codex.py"),
    );
    let launch = super::cli_resolve::fixture_launch(&exe);
    for (old_thread, expected) in [
        ("t", Ok(None)),
        ("gone", Ok(Some("gone".into()))),
        ("wrong-reviewer", Err("runtime_scope_mismatch")),
    ] {
        let mut driver = CodexAppServerHarness::connect(&launch, &scope, &scope)
            .await
            .unwrap();
        let result = driver
            .drive(Op::Open {
                model: None,
                resume: Some(old_thread.into()),
            })
            .await
            .map(|event| match event {
                Event::Thread {
                    id,
                    replaced_thread,
                    ..
                } => {
                    assert_eq!(id, "t");
                    replaced_thread
                }
                unexpected => panic!("unexpected observation {unexpected:?}"),
            });
        assert_eq!(result, expected);
        assert!(driver.unresolved_attempt().is_none());
        if expected.is_ok() {
            let cid = conversation(&scope);
            let transcript = || {
                super::HarnessTranscript::new(&scope, &cid, "bot", None, super::HarnessRole::Direct)
            };
            let mut runtime = identity(RuntimeKind::Codex);
            runtime.model = None;
            assert_eq!(
                driver
                    .drive(Op::Start {
                        identity: Box::new(runtime.clone()),
                        transcript: Box::new(transcript()),
                        input: if old_thread == "gone" {
                            "unauthorized-http"
                        } else {
                            "unauthorized"
                        }
                        .into(),
                        images: Vec::new(),
                    })
                    .await,
                Ok(Event::Turn("u".into()))
            );
            assert_eq!(
                driver.drive(Op::Next).await,
                Ok(Event::Completed {
                    usage: None,
                    attempt: runtime.attempt_id.clone(),
                    status: "failed".into(),
                    failure: Some(CodexTurnFailure::Unauthorized),
                })
            );
            assert!(driver.unresolved_attempt().is_none());
            assert_eq!(
                transcript().receipt(&runtime).unwrap().unwrap(),
                json!({"phase":"terminal","status":"failed","sessionId":"t"})
            );
        }
        assert_eq!(driver.drive(Op::Close).await, Ok(Event::Ack));
    }
}

#[tokio::test]
async fn codex_resume_falls_back_on_request_rejected_but_not_on_auth_error() {
    let dir = tempfile::tempdir().unwrap();
    let scope = dir.path().canonicalize().unwrap();
    let exe = install(
        &scope,
        "codex-resume-fallback",
        r#"#!/usr/bin/env python3
import json, os, sys

def read():
    line = sys.stdin.readline()
    return json.loads(line) if line else None

def send(message):
    print(json.dumps(message), flush=True)

msg = read()
assert msg["method"] == "initialize"
send({"id": msg["id"], "result": {"userAgent": "fixture/1.0"}})
msg = read()
assert msg["method"] == "initialized"

msg = read()
assert msg["method"] == "thread/resume"
thread = msg["params"]["threadId"]
if thread == "auth-error":
    send({"id": msg["id"], "error": {"code": -32000, "message": "401 Unauthorized: invalid api key"}})
    # Must NOT open a new thread on auth error
    sys.exit(0 if not sys.stdin.readline() else 1)

send({"id": msg["id"], "error": {"code": -32600, "message": "thread directory unreadable"}})
msg = read()
assert msg["method"] == "thread/start"
send({
    "id": msg["id"],
    "result": {
        "thread": {"id": "fresh-codex-thread"},
        "model": "fixture",
        "cwd": os.getcwd(),
        "sandbox": {"type": "readOnly"},
        "approvalPolicy": "on-request",
        "approvalsReviewer": "user",
    },
})
"#,
    );
    let launch = super::cli_resolve::fixture_launch(&exe);

    let mut fallback_driver = CodexAppServerHarness::connect(&launch, &scope, &scope)
        .await
        .unwrap();
    let opened = fallback_driver
        .drive(Op::Open {
            model: None,
            resume: Some("rejected-thread".into()),
        })
        .await
        .unwrap();
    match opened {
        Event::Thread {
            id,
            replaced_thread,
            ..
        } => {
            assert_eq!(id, "fresh-codex-thread");
            assert_eq!(replaced_thread.as_deref(), Some("rejected-thread"));
        }
        other => panic!("unexpected observation {other:?}"),
    }
    assert_eq!(fallback_driver.drive(Op::Close).await, Ok(Event::Ack));

    let mut auth_driver = CodexAppServerHarness::connect(&launch, &scope, &scope)
        .await
        .unwrap();
    let err = auth_driver
        .drive(Op::Open {
            model: None,
            resume: Some("auth-error".into()),
        })
        .await
        .unwrap_err();
    assert_eq!(err, "codex_unauthorized");
    assert_eq!(auth_driver.drive(Op::Close).await, Ok(Event::Ack));
}

#[tokio::test]
async fn managed_file_callbacks_revalidate_worker_claim_and_physical_diff() {
    use peer_protocol::{ConversationExecutionIdentity, ExecutionResourceOwner};
    use peer_store::{ExecutionResourceStore, ResourceAcquire};
    let sandbox = tempfile::tempdir().unwrap();
    let home = sandbox.path().canonicalize().unwrap();
    let main = home.join("primary");
    fs::create_dir(&main).unwrap();
    let git = |at: &Path, args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(at)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "user.name=Fixture",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        String::from_utf8(output.stdout).unwrap()
    };
    git(&main, &["init", "-b", "main"]);
    fs::write(main.join("artifact.txt"), "base\n").unwrap();
    git(&main, &["add", "artifact.txt"]);
    git(&main, &["commit", "-m", "base"]);
    let baseline = git(&main, &["rev-parse", "HEAD"]);
    let tree = home.join("goal-plans/worktrees/run/run");
    fs::create_dir_all(tree.parent().unwrap()).unwrap();
    git(
        &main,
        &[
            "worktree",
            "add",
            "--detach",
            tree.to_str().unwrap(),
            baseline.trim(),
        ],
    );
    let exe = install(
        &home,
        "codex",
        include_str!("../../tests/fixtures/harness-codex.py"),
    );
    let mut store = ExecutionResourceStore::open_or_initialize(&home).unwrap();
    let mut frozen = identity(RuntimeKind::Codex);
    let (dev, ino) = peer_store::path_dev_ino(&tree).unwrap();
    frozen.worktree_id = Some(format!("{dev:x}-{ino:x}"));
    let at = "2026-12-05T00:00:00Z";
    for mode in [
        "managed-unclaimed",
        "managed-escape",
        "managed-revoked",
        "managed-allow",
    ] {
        frozen.attempt_id = uuid::Uuid::new_v4().to_string();
        let cid = conversation(&home);
        let owner = ExecutionResourceOwner::NativeWorker {
            workspace_id: "bot".into(),
            execution: ConversationExecutionIdentity {
                conversation_id: cid.clone(),
                stream_id: frozen.attempt_id.clone(),
            },
            tool_call_id: None,
            host_epoch: "lease".into(),
        };
        let ResourceAcquire::Acquired(claim) = store
            .acquire_owned(
                owner,
                &[peer_store::checkout_write_scope(&tree).unwrap()],
                None,
                at,
            )
            .unwrap()
        else {
            panic!("checkout unavailable")
        };
        let checkout =
            super::WorkerCheckout::bind(&home, &tree, &main, &frozen, claim.clone(), "lease")
                .unwrap();
        assert!(
            super::WorkerCheckout::bind(&home, &main, &main, &frozen, claim.clone(), "lease")
                .is_err()
        );
        let mut driver =
            CodexAppServerHarness::connect(&super::cli_resolve::fixture_launch(&exe), &tree, &home)
                .await
                .unwrap();
        driver
            .drive(Op::Open {
                model: Some("fixture".into()),
                resume: None,
            })
            .await
            .unwrap();
        driver
            .drive(Op::Start {
                identity: Box::new(frozen.clone()),
                input: mode.into(),
                images: Vec::new(),
                transcript: Box::new(super::HarnessTranscript::new(
                    &home,
                    &cid,
                    "bot",
                    None,
                    super::HarnessRole::Worker,
                )),
            })
            .await
            .unwrap();
        assert!(matches!(
            driver.drive(Op::Next).await.unwrap(),
            Event::Item {
                completed: false,
                ..
            }
        ));
        let Event::Approval { ticket, .. } = driver.drive(Op::Next).await.unwrap() else {
            panic!("approval required")
        };
        if mode == "managed-revoked" {
            store.finish_owned(&claim, at).unwrap();
        }
        driver
            .drive(Op::Decide {
                ticket,
                approval: Some(super::HarnessApproval::fixture()),
                checkout: (mode != "managed-unclaimed").then(|| Box::new(checkout)),
            })
            .await
            .unwrap();
        assert!(matches!(
            driver.drive(Op::Next).await.unwrap(),
            Event::Item {
                completed: true,
                ..
            }
        ));
        assert!(matches!(
            driver.drive(Op::Next).await.unwrap(),
            Event::Completed { .. }
        ));
        driver.drive(Op::Close).await.unwrap();
        if mode != "managed-revoked" {
            store.finish_owned(&claim, at).unwrap();
        }
        let diff = git(
            &tree,
            &["diff", "--no-ext-diff", "HEAD", "--", "artifact.txt"],
        );
        assert_eq!(
            diff.contains("+reviewed candidate"),
            mode == "managed-allow"
        );
        assert_eq!(git(&main, &["status", "--porcelain"]), "");
        assert_eq!(git(&main, &["rev-parse", "HEAD"]), baseline);
        assert!(!tree.parent().unwrap().join("escape.txt").exists());
    }
}

#[tokio::test]
async fn codex_probe_allows_cold_start_but_bounds_a_stalled_fixture() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let slow = install(
        &home,
        "codex-slow",
        r#"#!/bin/sh
sleep 0.65
if [ "$2" = "--stdio" ]; then
    read -r message
    printf '%s\n' '{"id":1,"result":{"userAgent":"fixture/slow"}}'
    read -r message
else
    mkdir -p schema/v2
    printf '%s\n' '{"properties":{"model":{},"sandbox":{},"approvalPolicy":{},"approvalsReviewer":{},"cwd":{}}}' > schema/v2/ThreadStartParams.json
    printf '%s\n' '{"properties":{"threadId":{},"input":{},"model":{},"effort":{}}}' > schema/v2/TurnStartParams.json
fi
"#,
    );
    let slow = super::cli_resolve::fixture_launch(&slow);
    let (handshake, schema) = tokio::join!(
        super::codex::handshake(&slow, &home),
        super::codex::schema(&slow, &home)
    );
    assert_eq!(handshake.unwrap_err(), "runtime_disconnected");
    assert!(schema.unwrap().supports_direct_chat);

    let stalled_home = home.join("stalled");
    fs::create_dir(&stalled_home).unwrap();
    let stalled = install(&home, "codex-stalled", "#!/bin/sh\nexec sleep 30\n");
    let stalled = super::cli_resolve::fixture_launch(&stalled);
    let (handshake, schema) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(
            super::codex::handshake(&stalled, &stalled_home),
            super::codex::schema(&stalled, &stalled_home)
        )
    })
    .await
    .expect("both probe attempts must stop inside their hard deadlines");
    assert_eq!(handshake.unwrap_err(), "runtime_probe_timeout");
    assert_eq!(schema.unwrap_err(), "runtime_probe_timeout");
}

#[tokio::test]
async fn codex_local_image_uses_isolated_tempdir_cleans_up_and_schema_detects_image_support() {
    for fast in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let capture = home.join("codex-turn-start.json");
        let script = install(
            &home,
            "codex-image-mock",
            &format!(
                r#"#!/usr/bin/env python3
import json, os, stat, sys

capture_path = {capture:?}
if len(sys.argv) >= 3 and sys.argv[2] == "generate-json-schema":
    out = sys.argv[sys.argv.index("--out") + 1]
    os.makedirs(os.path.join(out, "v2"), exist_ok=True)
    with open(os.path.join(out, "v2", "ThreadStartParams.json"), "w") as f:
        json.dump({{"properties": {{"cwd": {{}}, "model": {{}}, "sandbox": {{}}, "approvalPolicy": {{}}, "approvalsReviewer": {{}}}}}}, f)
    with open(os.path.join(out, "v2", "TurnStartParams.json"), "w") as f:
        json.dump({{
            "properties": {{"threadId": {{}}, "input": {{}}, "model": {{}}, "effort": {{}}, "serviceTierForTurn": {{}}}},
            "definitions": {{
                "UserInput": {{
                    "oneOf": [
                        {{"properties": {{"type": {{"enum": ["text"]}}}}}},
                        {{"properties": {{"type": {{"enum": ["localImage"]}}, "path": {{"type": "string"}}}}}},
                    ]
                }}
            }}
        }}, f)
    sys.exit(0)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        sys.stdout.write(json.dumps({{"id": mid, "result": {{"userAgent": "codex-mock/1.0"}}}}) + "\n")
    elif method == "model/list":
        print(json.dumps({{"id":mid,"result":{{"data":[{{"model":"gpt-5","hidden":False,"supportedReasoningEfforts":[],"serviceTiers":[{{"id":"fast"}}]}}]}}}}))
    elif method == "thread/start":
        cwd = msg["params"]["cwd"]
        sys.stdout.write(json.dumps({{
            "id": mid,
            "result": {{
                "thread": {{"id": "thr-img"}},
                "model": "gpt-5",
                "cwd": cwd,
                "sandbox": {{"type": "readOnly"}},
                "approvalPolicy": "on-request",
                "approvalsReviewer": "user",
            }}
        }}) + "\n")
    elif method == "turn/start":
        inp = msg["params"]["input"]
        img_item = [x for x in inp if x.get("type") == "localImage"][0]
        p = img_item["path"]
        st_file = os.stat(p)
        st_dir = os.stat(os.path.dirname(p))
        with open(capture_path, "w") as f:
            json.dump({{
                "input": inp,"params":msg["params"],
                "exists": os.path.isfile(p),
                "fileMode": stat.S_IMODE(st_file.st_mode),
                "dirMode": stat.S_IMODE(st_dir.st_mode),
                "dirPath": os.path.dirname(p),
            }}, f)
        sys.stdout.write(json.dumps({{"id": mid, "result": {{"turn": {{"id": "turn-img"}}}}}}) + "\n")
        sys.stdout.write(json.dumps({{
            "method": "turn/completed",
            "params": {{"threadId": "thr-img", "turn": {{"id": "turn-img", "status": "completed"}}}},
        }}) + "\n")
    sys.stdout.flush()
"#,
                capture = capture.to_string_lossy()
            ),
        );
        let launch = super::cli_resolve::fixture_launch(&script);
        let (models, caps) = super::codex::inspect(&launch, &home).await.unwrap();
        assert!(models.routing_models[0].supports_fast_mode);
        assert_eq!(caps.supports_image_input, Some(true));

        let cid = conversation(&home);
        let transcript =
            super::HarnessTranscript::new(&home, &cid, "bot", None, super::HarnessRole::Direct);
        let mut harness = super::CodexAppServerHarness::connect_production(
            &home,
            peer_protocol::LocalAccessLevel::RestrictedLocal,
            &peer_protocol::runtime_harness::RuntimeBinding {
                kind: RuntimeKind::Codex,
                model: Some("gpt-5".into()),
                fast_mode: Some(fast),
                ..Default::default()
            },
            super::AdmittedCodexLaunch(launch, fast),
        )
        .await
        .unwrap();
        harness
            .drive(Op::Open {
                model: None,
                resume: None,
            })
            .await
            .unwrap();
        let img = super::ExternalImageAttachment {
            mime_type: "image/png".into(),
            bytes: b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec(),
            name: Some("secret.png".into()),
        };
        harness
            .drive(Op::Start {
                identity: Box::new({
                    let mut id = identity(RuntimeKind::Codex);
                    id.fast_mode = Some(fast);
                    id
                }),
                transcript: Box::new(transcript),
                input: "check image".into(),
                images: vec![img],
            })
            .await
            .unwrap();
        assert!(matches!(
            harness.drive(Op::Next).await.unwrap(),
            Event::Completed { status, .. } if status == "completed"
        ));
        let receipt_check =
            super::HarnessTranscript::new(&home, &cid, "bot", None, super::HarnessRole::Direct);
        let mut expected = identity(RuntimeKind::Codex);
        expected.fast_mode = Some(fast);
        assert!(
            receipt_check.receipt(&expected).unwrap().is_some(),
            "frozen fast_mode={fast} must match persisted transcript receipt without identity conflict"
        );
        let recorded: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&capture).unwrap()).unwrap();
        assert_eq!(
            recorded["params"].get("serviceTierForTurn"),
            fast.then(|| json!("fast")).as_ref()
        );
        assert_eq!(recorded["exists"], true);
        assert_eq!(recorded["dirMode"], 0o700);
        assert_eq!(recorded["fileMode"], 0o600);
        let dir_path = PathBuf::from(recorded["dirPath"].as_str().unwrap());
        assert!(!dir_path.to_string_lossy().contains(".peer-agent"));
        // Tempdir must already be deleted once turn/completed finished.
        assert!(!dir_path.exists());
        let items = recorded["input"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["type"], "localImage");
        assert_eq!(
            items[1],
            serde_json::json!({"type": "text", "text": "check image"})
        );
        harness.drive(Op::Close).await.unwrap();
    }
}

#[tokio::test]
async fn claude_stream_json_sends_image_content_blocks_image_only_and_preserves_text_only_string() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let ws = home.join("ws");
    fs::create_dir(&ws).unwrap();
    let capture = home.join("claude-stdin.jsonl");
    let script = install(
        &home,
        "claude-mock",
        &format!(
            r#"#!/usr/bin/env python3
import json, sys

capture_path = {capture:?}
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if msg.get("type") == "control_request":
        rid = msg["request_id"]
        sys.stdout.write(json.dumps({{
            "type": "control_response",
            "response": {{"subtype": "success", "request_id": rid, "response": {{"models": []}}}},
        }}) + "\n")
        sys.stdout.flush()
    elif msg.get("type") == "user":
        sid = msg.get("session_id", "")
        with open(capture_path, "a") as f:
            f.write(json.dumps(msg) + "\n")
        sys.stdout.write(json.dumps({{
            "type": "system",
            "subtype": "init",
            "session_id": sid,
            "model": "claude-sonnet-4-6",
        }}) + "\n")
        sys.stdout.write(json.dumps({{
            "type": "result",
            "subtype": "success",
            "session_id": sid,
            "is_error": False,
            "result": "done",
        }}) + "\n")
        sys.stdout.flush()
        break
"#,
            capture = capture.to_string_lossy()
        ),
    );
    let manifest = crate::manifest::ManifestCatalog::get("claude_code").unwrap();
    let mut config = crate::manifest::preset(manifest);
    config.settings.binary_path = Some(script.to_string_lossy().into_owned());
    let frozen_inst = crate::manifest::FrozenRuntimeInstance {
        revision: 1,
        instance: config,
    };
    let cid = conversation(&home);
    let png = super::ExternalImageAttachment {
        mime_type: "image/png".into(),
        bytes: b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec(),
        name: Some("pic.png".into()),
    };

    for (tag, prompt, imgs) in [
        ("text-only", "hello plain", vec![]),
        ("img-text", "describe it", vec![png.clone()]),
        ("img-only", "   ", vec![png.clone()]),
    ] {
        let mut launch = super::cli_resolve::fixture_launch(&script);
        let cfg_dir = home.join(format!("cfg-{tag}"));
        fs::create_dir(&cfg_dir).unwrap();
        launch.config_override = Some(("CLAUDE_CONFIG_DIR".into(), cfg_dir));
        let mut driver = super::ClaudeStreamJsonDriver::connect(
            super::AdmittedClaudeLaunch::new(launch),
            &frozen_inst,
            &ws,
            &home,
            super::RuntimePermissionTranslator::ReadOnly,
            None,
        )
        .await
        .unwrap();
        let mut id = identity(RuntimeKind::ClaudeCode);
        id.attempt_id = format!("attempt-{tag}");
        let tr =
            super::HarnessTranscript::new(&home, &cid, "bot", None, super::HarnessRole::Direct);
        driver.start(id, tr, prompt, &imgs).await.unwrap();
        let cancel = crate::CancellationToken::new();
        assert!(matches!(
            driver.next(&cancel).await.unwrap(),
            super::ClaudeObservation::Completed { success: true, .. }
        ));
        driver.stop().await.unwrap();
    }

    let lines: Vec<serde_json::Value> = fs::read_to_string(&capture)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    // 1. text-only keeps plain string content (zero regression)
    assert_eq!(
        lines[0]["message"]["content"],
        serde_json::json!("hello plain")
    );
    // 2. image + text uses Anthropic content blocks array
    let c1 = lines[1]["message"]["content"].as_array().unwrap();
    assert_eq!(c1.len(), 2);
    assert_eq!(c1[0]["type"], "image");
    assert_eq!(c1[0]["source"]["type"], "base64");
    assert_eq!(c1[0]["source"]["media_type"], "image/png");
    assert_eq!(c1[0]["source"]["data"], png.base64());
    assert_eq!(
        c1[1],
        serde_json::json!({"type": "text", "text": "describe it"})
    );
    // 3. image-only omits empty text block
    let c2 = lines[2]["message"]["content"].as_array().unwrap();
    assert_eq!(c2.len(), 1);
    assert_eq!(c2[0]["type"], "image");
}

#[tokio::test]
async fn claude_connect_configured_passes_model_effort_and_preserves_failure_detail() {
    configured_stream("normal").await;
}

#[tokio::test]
async fn claude_21354_failure_streams() {
    for case in ["auth", "eof", "wrong", "argument"] {
        configured_stream(case).await;
    }
}

async fn configured_stream(case: &str) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let home = root.join("home");
    let ws = root.join("ws");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    let args_capture = root.join("claude-args.json");
    let script = install(
        &root,
        "claude-configured",
        &format!(
            r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
with open({args_capture:?}, "w") as f:
    json.dump(args, f)
session = None
for i, a in enumerate(args):
    if a in ("--session-id", "--resume") and i + 1 < len(args):
        session = args[i + 1]
for raw in sys.stdin:
    msg = json.loads(raw)
    if msg.get("type") == "control_request":
        sys.stdout.write(json.dumps({{
            "type": "control_response",
            "response": {{"subtype": "success", "request_id": msg["request_id"], "response": {{}}}}
        }}) + "\n")
        sys.stdout.flush()
    elif msg.get("type") == "user":
        sys.stdout.write(json.dumps({{"type": "system", "subtype": "init", "session_id": session, "model": "claude-sonnet-4-6"}}) + "\n")
        if "{case}" != "normal":
            if "{case}" == "argument":
                print("unknown option --secret=untrusted",file=sys.stderr,flush=True)
                print("non JSON",flush=True)
                break
            print(json.dumps({{"type":"system","subtype":"status","session_id":session}}))
            print(json.dumps({{"type":"assistant","session_id":"foreign" if "{case}" == "wrong" else session,"is_api_error_message":True,"error":"authentication_failed","api_error":"no_credential","message":{{"content":[{{"type":"text","text":"do not render"}}]}}}}),flush=True)
            if "{case}" != "eof":
                print(json.dumps({{"type":"result","session_id":session,"subtype":"success","is_error":True,"terminal_reason":"api_error","result":"Not logged in · Please run /login"}}),flush=True)
            break
        sys.stdout.write(json.dumps({{
            "type": "assistant",
            "session_id": session,
            "message": {{
                "id": "m1",
                "content": [{{"type": "tool_use", "id": "tu-1", "name": "Read", "input": {{"file_path": "/tmp/a.txt"}}}}]
            }}
        }}) + "\n")
        sys.stdout.write(json.dumps({{
            "type": "result",
            "subtype": "error_during_execution",
            "is_error": True,
            "session_id": session,
            "uuid": "res-1",
            "result": "No conversation found with session ID abc",
            "usage": {{"input_tokens": 12, "output_tokens": 5}}
        }}) + "\n")
        sys.stdout.flush()
        break
"#,
            args_capture = args_capture.to_string_lossy()
        ),
    );
    let manifest = crate::manifest::ManifestCatalog::get("claude_code").unwrap();
    let mut config = crate::manifest::preset(manifest);
    config.settings.binary_path = Some(script.to_string_lossy().into_owned());
    let frozen_inst = crate::manifest::FrozenRuntimeInstance {
        revision: 1,
        instance: config,
    };
    let cid = conversation(&home);
    let mut launch = super::cli_resolve::fixture_launch(&script);
    let cfg_dir = home.join("cfg-model");
    fs::create_dir(&cfg_dir).unwrap();
    launch.config_override = Some(("CLAUDE_CONFIG_DIR".into(), cfg_dir));

    let mut driver = super::ClaudeStreamJsonDriver::connect_configured(
        super::AdmittedClaudeLaunch::new(launch),
        &frozen_inst,
        &ws,
        &home,
        super::RuntimePermissionTranslator::ReadOnly,
        None,
        Some("claude-sonnet-4-6"),
        Some("high"),
    )
    .await
    .unwrap();
    let mut id = identity(RuntimeKind::ClaudeCode);
    id.attempt_id = "attempt-configured".into();
    let tr = super::HarnessTranscript::new(&home, &cid, "bot", None, super::HarnessRole::Direct);
    driver.start(id, tr, "hi", &[]).await.unwrap();
    let cancel = crate::CancellationToken::new();
    if case != "normal" {
        let result = driver.next(&cancel).await;
        if case == "auth" {
            assert!(matches!(
                result,
                Ok(super::ClaudeObservation::Completed {
                    success: false,
                    result: None
                })
            ));
            assert_eq!(driver.last_error_detail(), Some("authentication failed"));
        } else {
            assert_eq!(
                result.err(),
                Some(match case {
                    "wrong" => "runtime_scope_mismatch",
                    "argument" => "runtime_cli_invalid_argument",
                    _ => "claude_auth_result_unconfirmed",
                })
            );
        }
        driver.stop().await.unwrap();
        return;
    }
    let first = driver.next(&cancel).await.unwrap();
    assert!(matches!(
        first,
        super::ClaudeObservation::ToolProposed { ref id, name: "Read" } if id == "tu-1"
    ));
    let tool_input = driver.take_tool_input("tu-1").unwrap();
    assert_eq!(tool_input["file_path"], "/tmp/a.txt");
    let second = driver.next(&cancel).await.unwrap();
    assert!(matches!(
        second,
        super::ClaudeObservation::Completed {
            success: false,
            result: None
        }
    ));
    assert_eq!(driver.observed_model(), Some("claude-sonnet-4-6"));
    assert_eq!(driver.observed_usage().unwrap().total_tokens, 17);
    assert_eq!(
        driver.last_error_detail(),
        Some("No conversation found with session ID abc")
    );
    driver.stop().await.unwrap();

    let passed_args: Vec<String> =
        serde_json::from_str(&fs::read_to_string(&args_capture).unwrap()).unwrap();
    assert!(
        passed_args
            .windows(2)
            .any(|w| w == ["--model", "claude-sonnet-4-6"])
    );
    assert!(passed_args.windows(2).any(|w| w == ["--effort", "high"]));
}

#[cfg(unix)]
#[tokio::test]
async fn claude_hook_discovery_and_native_shell_isolation() {
    use super::RuntimePermissionTranslator;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let home = root.join("data-home");
    let ws = root.join("workspace");
    let src = ws.join("src");
    let ssh = ws.join(".ssh");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&ssh).unwrap();
    fs::write(src.join("main.rs"), "fn main() {}\n").unwrap();
    fs::write(ssh.join("id_rsa"), "private").unwrap();
    let outside = root.join("outside-dir");
    fs::create_dir_all(&outside).unwrap();

    let script = install(
        &home,
        "claude-hook-parity",
        r#"#!/usr/bin/env python3
import http.client, json, os, sys

args = sys.argv[1:]
sid = args[args.index("--session-id") + 1]
port = int(os.environ["PEER_CLAUDE_HOOK_PORT"])
token = os.environ["PEER_CLAUDE_HOOK_TOKEN"]

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def call_hook(tool_use_id, tool_name, tool_input):
    event = {
        "hook_event_name": "PreToolUse",
        "session_id": sid,
        "cwd": os.getcwd(),
        "tool_use_id": tool_use_id,
        "tool_name": tool_name,
        "tool_input": tool_input,
    }
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    conn.request("POST", "/pre-tool-use", json.dumps(event), {
        "Authorization": f"Bearer {token}",
        "Content-Type": "application/json",
    })
    resp = conn.getresponse()
    body = json.loads(resp.read().decode("utf-8"))
    conn.close()
    return body["hookSpecificOutput"]["permissionDecision"]

for raw in sys.stdin:
    msg = json.loads(raw)
    if msg.get("type") == "control_request":
        send({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": msg["request_id"], "response": {}},
        })
        continue
    if msg.get("type") == "user":
        cases = json.loads(msg["message"]["content"])
        send({"type": "system", "subtype": "init", "session_id": sid, "model": "claude-sonnet-4-6"})
        blocks = [
            {"type": "tool_use", "id": c["id"], "name": c["name"], "input": c["input"]}
            for c in cases
        ]
        send({"type": "assistant", "session_id": sid, "message": {"id": "m1", "content": blocks}})
        decisions = {}
        results = []
        for c in cases:
            dec = call_hook(c["id"], c["name"], c["input"])
            decisions[c["id"]] = dec
            results.append({
                "type": "tool_result",
                "tool_use_id": c["id"],
                "is_error": dec != "allow",
                "content": dec,
            })
        send({"type": "user", "session_id": sid, "message": {"content": results}})
        send({
            "type": "result",
            "session_id": sid,
            "subtype": "success",
            "is_error": False,
            "result": json.dumps(decisions),
        })
        sys.exit(0)
"#,
    );

    let manifest = crate::manifest::ManifestCatalog::get("claude_code").unwrap();
    let mut config = crate::manifest::preset(manifest);
    config.settings.binary_path = Some(script.to_string_lossy().into_owned());
    let frozen_inst = crate::manifest::FrozenRuntimeInstance {
        revision: 1,
        instance: config,
    };

    let run_cases = |permission: RuntimePermissionTranslator,
                     cases: serde_json::Value,
                     approve_ids: &'static [&'static str],
                     suffix: &str| {
        let script = script.clone();
        let frozen_inst = frozen_inst.clone();
        let ws = ws.clone();
        let home = home.clone();
        let suffix = suffix.to_owned();
        async move {
            let cid = conversation(&home);
            let mut launch = super::cli_resolve::fixture_launch(&script);
            let cfg_dir = home.join(format!("cfg-{suffix}"));
            fs::create_dir_all(&cfg_dir).unwrap();
            launch.config_override = Some(("CLAUDE_CONFIG_DIR".into(), cfg_dir));
            let mut driver = super::ClaudeStreamJsonDriver::connect_configured(
                super::AdmittedClaudeLaunch::new(launch),
                &frozen_inst,
                &ws,
                &home,
                permission,
                None,
                None,
                None,
            )
            .await
            .unwrap();
            let mut id = identity(RuntimeKind::ClaudeCode);
            id.attempt_id = format!("attempt-{suffix}");
            id.turn_id = format!("turn-{suffix}");
            let tr =
                super::HarnessTranscript::new(&home, &cid, "bot", None, super::HarnessRole::Direct);
            driver.start(id, tr, &cases.to_string(), &[]).await.unwrap();
            let cancel = crate::CancellationToken::new();
            let mut prompted = Vec::new();
            let final_result;
            loop {
                match driver.next(&cancel).await.unwrap() {
                    super::ClaudeObservation::Approval(request) => {
                        let allow = approve_ids.contains(&request.id.as_str());
                        prompted.push((request.id.clone(), request.tool, request.force_approval));
                        driver.decide(*request, allow).await.unwrap();
                    }
                    super::ClaudeObservation::Completed { success, result } => {
                        assert!(success, "expected completed turn for {suffix}");
                        final_result = result;
                        break;
                    }
                    _ => {}
                }
            }
            driver.stop().await.unwrap();
            (
                serde_json::from_str::<serde_json::Value>(final_result.as_deref().unwrap())
                    .unwrap(),
                prompted,
            )
        }
    };

    // 1. ReadOnly: in-workspace Glob/Grep/LS allowed; outside/.ssh/traversal/Bash hard-denied
    let (ro_decisions, ro_prompted) = run_cases(
        RuntimePermissionTranslator::ReadOnly,
        json!([
            {"id": "g1", "name": "Glob", "input": {"pattern": "**/*.rs"}},
            {"id": "r1", "name": "Grep", "input": {"pattern": "fn main", "path": "src"}},
            {"id": "l1", "name": "LS", "input": {"path": "src"}},
            {"id": "g_out", "name": "Glob", "input": {"path": outside.to_string_lossy(), "pattern": "*"}},
            {"id": "r_ssh", "name": "Grep", "input": {"path": ".ssh", "pattern": "private"}},
            {"id": "g_trav", "name": "Glob", "input": {"pattern": "../outside-dir/*"}},
            {"id": "b_ro", "name": "Bash", "input": {"command": "git status --short"}},
        ]),
        &[],
        "readonly",
    )
    .await;
    assert!(
        ro_prompted.is_empty(),
        "ReadOnly must not prompt: {ro_prompted:?}"
    );
    assert_eq!(ro_decisions["g1"], "allow", "{ro_decisions}");
    assert_eq!(ro_decisions["r1"], "allow", "{ro_decisions}");
    assert_eq!(ro_decisions["l1"], "allow", "{ro_decisions}");
    assert_eq!(ro_decisions["g_out"], "deny", "{ro_decisions}");
    assert_eq!(ro_decisions["r_ssh"], "deny", "{ro_decisions}");
    assert_eq!(ro_decisions["g_trav"], "deny", "{ro_decisions}");
    assert_eq!(ro_decisions["b_ro"], "deny", "{ro_decisions}");

    // ADR 156 §5 requires verified isolation before prompting.
    for (tier, tag) in [
        (RuntimePermissionTranslator::Ask, "ask"),
        (RuntimePermissionTranslator::AutoWorkspace, "auto"),
    ] {
        let (decisions, prompted) = run_cases(
            tier,
            json!([
                {"id": "b_allow", "name": "Bash", "input": {"command": "git status --short"}},
                {"id": "b_deny", "name": "Bash", "input": {"command": "ls -la"}},
                {"id": "b_env", "name": "Bash", "input": {"command": "cat .env"}},
                {"id": "b_ssh", "name": "Bash", "input": {"command": "cat ~/.ssh/id_rsa"}},
                {"id": "ps1", "name": "PowerShell", "input": {"command": "Get-Location"}},
            ]),
            &["b_allow"],
            tag,
        )
        .await;
        assert!(prompted.is_empty(), "{tag}: {prompted:?}");
        assert_eq!(decisions["b_allow"], "deny", "{tag}: {decisions}");
        assert_eq!(decisions["b_deny"], "deny", "{tag}: {decisions}");
        assert_eq!(decisions["b_env"], "deny", "{tag}: {decisions}");
        assert_eq!(decisions["b_ssh"], "deny", "{tag}: {decisions}");
        assert_eq!(decisions["ps1"], "deny", "{tag}: {decisions}");
    }

    // 3. FullAccess: in-workspace Glob/Grep/LS allowed; .env/.ssh Bash & PowerShell denied
    let (full_decisions, full_prompted) = run_cases(
        RuntimePermissionTranslator::FullAccess,
        json!([
            {"id": "g2", "name": "Glob", "input": {"pattern": "**/*.rs"}},
            {"id": "r2", "name": "Grep", "input": {"pattern": "fn main", "path": "src"}},
            {"id": "l2", "name": "LS", "input": {"path": "src"}},
            {"id": "b_ok", "name": "Bash", "input": {"command": "git status --short"}},
            {"id": "b_env", "name": "Bash", "input": {"command": "cat .env"}},
            {"id": "b_ssh", "name": "Bash", "input": {"command": "cat ~/.ssh/id_rsa"}},
            {"id": "ps1", "name": "PowerShell", "input": {"command": "Get-Location"}},
        ]),
        &[],
        "full",
    )
    .await;
    assert!(
        full_prompted.is_empty(),
        "FullAccess must not prompt: {full_prompted:?}"
    );
    assert_eq!(full_decisions["g2"], "allow", "{full_decisions}");
    assert_eq!(full_decisions["r2"], "allow", "{full_decisions}");
    assert_eq!(full_decisions["l2"], "allow", "{full_decisions}");
    assert_eq!(full_decisions["b_ok"], "deny", "{full_decisions}");
    assert_eq!(full_decisions["b_env"], "deny", "{full_decisions}");
    assert_eq!(full_decisions["b_ssh"], "deny", "{full_decisions}");
    assert_eq!(full_decisions["ps1"], "deny", "{full_decisions}");
}

#[cfg(unix)]
#[tokio::test]
async fn claude_full_access_allows_external_non_protected_reads_but_blocks_writes_and_secrets() {
    use super::RuntimePermissionTranslator;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let home = base.join("peer-home");
    let ws = base.join("Peer-Agent");
    let knowledge = base.join("Peer-Knowledge");
    let decisions_dir = knowledge.join("knowledge/decisions");
    let external_ssh = base.join(".ssh");
    let host_matters = home.join("project-runtime/matters/m-other");
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::create_dir_all(&decisions_dir).unwrap();
    fs::create_dir_all(knowledge.join(".git")).unwrap();
    fs::create_dir_all(&external_ssh).unwrap();
    fs::create_dir_all(&host_matters).unwrap();
    fs::write(ws.join("src/main.rs"), "fn main() {}\n").unwrap();
    let adr_file = decisions_dir.join("00-adr-map.md");
    fs::write(&adr_file, "# ADR Map\nADR 156\n").unwrap();
    let ext_env = knowledge.join(".env");
    fs::write(&ext_env, "API_KEY=secret\n").unwrap();
    let ext_git = knowledge.join(".git/config");
    fs::write(&ext_git, "[core]\n").unwrap();
    let ssh_key = external_ssh.join("id_rsa");
    fs::write(&ssh_key, "PRIVATE KEY\n").unwrap();
    let host_spec = host_matters.join("spec.md");
    fs::write(&host_spec, "host private spec\n").unwrap();

    let script = install(
        &home,
        "claude-ext-read-parity",
        r#"#!/usr/bin/env python3
import http.client, json, os, sys

args = sys.argv[1:]
sid = args[args.index("--session-id") + 1]
port = int(os.environ["PEER_CLAUDE_HOOK_PORT"])
token = os.environ["PEER_CLAUDE_HOOK_TOKEN"]

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def call_hook(tool_use_id, tool_name, tool_input):
    event = {
        "hook_event_name": "PreToolUse",
        "session_id": sid,
        "cwd": os.getcwd(),
        "tool_use_id": tool_use_id,
        "tool_name": tool_name,
        "tool_input": tool_input,
    }
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    conn.request("POST", "/pre-tool-use", json.dumps(event), {
        "Authorization": f"Bearer {token}",
        "Content-Type": "application/json",
    })
    resp = conn.getresponse()
    body = json.loads(resp.read().decode("utf-8"))
    conn.close()
    return body["hookSpecificOutput"]["permissionDecision"]

for raw in sys.stdin:
    msg = json.loads(raw)
    if msg.get("type") == "control_request":
        send({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": msg["request_id"], "response": {}},
        })
        continue
    if msg.get("type") == "user":
        cases = json.loads(msg["message"]["content"])
        send({"type": "system", "subtype": "init", "session_id": sid, "model": "claude-sonnet-4-6"})
        blocks = [
            {"type": "tool_use", "id": c["id"], "name": c["name"], "input": c["input"]}
            for c in cases
        ]
        send({"type": "assistant", "session_id": sid, "message": {"id": "m-ext", "content": blocks}})
        decisions = {}
        results = []
        for c in cases:
            dec = call_hook(c["id"], c["name"], c["input"])
            decisions[c["id"]] = dec
            results.append({
                "type": "tool_result",
                "tool_use_id": c["id"],
                "is_error": dec != "allow",
                "content": dec,
            })
        send({"type": "user", "session_id": sid, "message": {"content": results}})
        send({
            "type": "result",
            "session_id": sid,
            "subtype": "success",
            "is_error": False,
            "result": json.dumps(decisions),
        })
        sys.exit(0)
"#,
    );

    let manifest = crate::manifest::ManifestCatalog::get("claude_code").unwrap();
    let mut config = crate::manifest::preset(manifest);
    config.settings.binary_path = Some(script.to_string_lossy().into_owned());
    let frozen_inst = crate::manifest::FrozenRuntimeInstance {
        revision: 1,
        instance: config,
    };

    let run_cases = |permission: RuntimePermissionTranslator,
                     cases: serde_json::Value,
                     suffix: &str| {
        let script = script.clone();
        let frozen_inst = frozen_inst.clone();
        let ws = ws.clone();
        let home = home.clone();
        let suffix = suffix.to_owned();
        async move {
            let cid = conversation(&home);
            let mut launch = super::cli_resolve::fixture_launch(&script);
            let cfg_dir = home.join(format!("cfg-ext-{suffix}"));
            fs::create_dir_all(&cfg_dir).unwrap();
            launch.config_override = Some(("CLAUDE_CONFIG_DIR".into(), cfg_dir));
            let mut driver = super::ClaudeStreamJsonDriver::connect_worker(
                super::AdmittedClaudeLaunch::new(launch),
                &frozen_inst,
                &ws,
                &home,
                permission,
                None,
            )
            .await
            .unwrap();
            let mut id = identity(RuntimeKind::ClaudeCode);
            id.attempt_id = format!("attempt-ext-{suffix}");
            id.turn_id = format!("turn-ext-{suffix}");
            let tr =
                super::HarnessTranscript::new(&home, &cid, "bot", None, super::HarnessRole::Worker);
            driver.start(id, tr, &cases.to_string(), &[]).await.unwrap();
            let cancel = crate::CancellationToken::new();
            let mut approvals = Vec::new();
            let final_result;
            loop {
                match driver.next(&cancel).await.unwrap() {
                    super::ClaudeObservation::Approval(request) => {
                        let force = request.force_approval;
                        approvals.push((request.id.clone(), request.tool, force));
                        // Auto-grant only non-forced approvals (mirrors FullLocal bridge)
                        driver.decide(*request, !force).await.unwrap();
                    }
                    super::ClaudeObservation::Completed { success, result } => {
                        assert!(success, "expected completed turn for {suffix}");
                        final_result = result;
                        break;
                    }
                    _ => {}
                }
            }
            driver.stop().await.unwrap();
            (
                serde_json::from_str::<serde_json::Value>(final_result.as_deref().unwrap())
                    .unwrap(),
                approvals,
            )
        }
    };

    // 1. FullAccess: external Read/Glob/Grep/LS on sibling Peer-Knowledge pass;
    //    external Edit/Write and protected paths (.env/.ssh/.git/host project-runtime) are hard-denied.
    let (full, full_approvals) = run_cases(
        RuntimePermissionTranslator::FullAccess,
        json!([
            {"id": "read_rel", "name": "Read", "input": {"file_path": "../Peer-Knowledge/knowledge/decisions/00-adr-map.md"}},
            {"id": "read_abs", "name": "Read", "input": {"file_path": adr_file.to_string_lossy()}},
            {"id": "glob_rel", "name": "Glob", "input": {"path": "../Peer-Knowledge/knowledge/decisions", "pattern": "*.md"}},
            {"id": "grep_abs", "name": "Grep", "input": {"path": decisions_dir.to_string_lossy(), "pattern": "ADR 156"}},
            {"id": "ls_rel", "name": "LS", "input": {"path": "../Peer-Knowledge/knowledge/decisions"}},
            {"id": "edit_ext", "name": "Edit", "input": {"file_path": adr_file.to_string_lossy(), "old_string": "ADR", "new_string": "X"}},
            {"id": "write_ext", "name": "Write", "input": {"file_path": knowledge.join("new.md").to_string_lossy(), "content": "nope"}},
            {"id": "read_env", "name": "Read", "input": {"file_path": ext_env.to_string_lossy()}},
            {"id": "read_ssh", "name": "Read", "input": {"file_path": ssh_key.to_string_lossy()}},
            {"id": "read_git", "name": "Read", "input": {"file_path": ext_git.to_string_lossy()}},
            {"id": "read_host", "name": "Read", "input": {"file_path": host_spec.to_string_lossy()}},
            {"id": "ls_host", "name": "LS", "input": {"path": host_matters.to_string_lossy()}},
        ]),
        "full",
    )
    .await;
    assert_eq!(full["read_rel"], "allow", "{full}");
    assert_eq!(full["read_abs"], "allow", "{full}");
    assert_eq!(full["glob_rel"], "allow", "{full}");
    assert_eq!(full["grep_abs"], "allow", "{full}");
    assert_eq!(full["ls_rel"], "allow", "{full}");
    assert_eq!(full["edit_ext"], "deny", "{full}");
    assert_eq!(full["write_ext"], "deny", "{full}");
    assert_eq!(full["read_env"], "deny", "{full}");
    assert_eq!(full["read_ssh"], "deny", "{full}");
    assert_eq!(full["read_git"], "deny", "{full}");
    assert_eq!(full["read_host"], "deny", "{full}");
    assert_eq!(full["ls_host"], "deny", "{full}");
    assert!(
        full_approvals
            .iter()
            .all(|(_, tool, force)| *tool == "Read" && !force),
        "FullAccess external Read should not force approval and writes/secrets must not prompt: {full_approvals:?}"
    );

    // 2. ReadOnly: all external reads stay denied without prompting.
    let (ro, ro_approvals) = run_cases(
        RuntimePermissionTranslator::ReadOnly,
        json!([
            {"id": "read_rel", "name": "Read", "input": {"file_path": "../Peer-Knowledge/knowledge/decisions/00-adr-map.md"}},
            {"id": "glob_rel", "name": "Glob", "input": {"path": "../Peer-Knowledge/knowledge/decisions", "pattern": "*.md"}},
            {"id": "ls_abs", "name": "LS", "input": {"path": decisions_dir.to_string_lossy()}},
        ]),
        "ro",
    )
    .await;
    assert!(
        ro_approvals.is_empty(),
        "ReadOnly must not prompt: {ro_approvals:?}"
    );
    assert_eq!(ro["read_rel"], "deny", "{ro}");
    assert_eq!(ro["glob_rel"], "deny", "{ro}");
    assert_eq!(ro["ls_abs"], "deny", "{ro}");

    // 3. AutoWorkspace: external discovery stays denied; external Read forces explicit approval.
    let (auto_ws, auto_approvals) = run_cases(
        RuntimePermissionTranslator::AutoWorkspace,
        json!([
            {"id": "read_rel", "name": "Read", "input": {"file_path": "../Peer-Knowledge/knowledge/decisions/00-adr-map.md"}},
            {"id": "glob_rel", "name": "Glob", "input": {"path": "../Peer-Knowledge/knowledge/decisions", "pattern": "*.md"}},
        ]),
        "auto",
    )
    .await;
    assert_eq!(auto_ws["glob_rel"], "deny", "{auto_ws}");
    assert_eq!(auto_ws["read_rel"], "deny", "{auto_ws}");
    assert_eq!(
        auto_approvals,
        vec![("read_rel".to_owned(), "Read", true)],
        "AutoWorkspace external Read must require forced approval"
    );
}

#[tokio::test]
async fn claude_login_plan_and_preflight_use_the_same_explicit_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let config = root.join("account with spaces");
    fs::create_dir(&config).unwrap();
    let program = install(
        &root,
        "claude",
        r#"#!/bin/sh
test "$1" = auth && test "$2" = status || exit 3
if test -f "$CLAUDE_CONFIG_DIR/empty"; then
    echo '{"loggedIn":false}'
    exit 1
fi
if test -f "$CLAUDE_CONFIG_DIR/active"; then
    echo '{"loggedIn":true}'
    exit 0
fi
echo 'unknown'
exit 2
"#,
    );
    let mut row =
        crate::manifest::preset(crate::manifest::ManifestCatalog::get("claude_code").unwrap());
    row.settings.binary_path = Some(program.display().to_string());
    row.settings.config_dir = Some(config.display().to_string());
    let instance = crate::manifest::FrozenRuntimeInstance {
        revision: 31,
        instance: row,
    };
    let plan = super::login_plan(&instance).await.unwrap();
    assert_eq!(plan["program"], program.display().to_string());
    assert_eq!(
        plan["env"]["CLAUDE_CONFIG_DIR"],
        config.display().to_string()
    );
    assert_eq!(plan["args"], serde_json::json!(["auth", "login"]));
    assert!(!super::requires_login(&instance).await);
    fs::write(config.join("empty"), []).unwrap();
    assert!(super::requires_login(&instance).await);
    fs::rename(config.join("empty"), config.join("active")).unwrap();
    assert!(!super::requires_login(&instance).await);
}
