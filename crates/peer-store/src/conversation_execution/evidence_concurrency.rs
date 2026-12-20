use super::*;
use crate::{NewConversation, ToolProvenance};
use serde_json::json;
use std::{fs, thread, time::Instant};

const AT: &str = "2026-11-18T00:00:00.000Z";
const CAPABILITY: &str = "local.file.read";
const MESSAGE: &str = "tool-answer";

fn facts(call: &str) -> (Value, Value) {
    (
        json!({"grantId":"grant","toolCallId":call,"granted":true,"duration":"once","decidedAt":AT}),
        json!({"toolCallId":call,"capabilityId":CAPABILITY,"status":"success",
            "outputPreview":{"text":"actual result"},"completedAt":AT,
            "evidence":{"toolCallId":call,"evidenceId":"evidence","summary":"read completed","artifactRefs":[]}}),
    )
}

fn tool(
    store: &ConversationStore,
    call: &str,
    stream: &str,
    edit_message: impl FnOnce(&mut Value),
) -> (String, ConversationExecutionToken) {
    let conversation = store
        .create(
            &NewConversation {
                title: "Evidence concurrency",
                workspace_path: None,
                mode: "chat",
                created_at: AT,
            },
            None,
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let history = store
        .read_committed(&conversation, None, log::MAX_BYTES)
        .unwrap();
    let (mut token, _) = store
        .claim_conversation_execution(
            &history,
            &NewConversationExecution {
                stream_id: stream,
                engine: "peer-native",
                owner: &NativeProcessRecorder {
                    boot_id: "test-boot".into(),
                    pid: std::process::id(),
                    pid_start: "test-start".into(),
                    host_id: "test-host".into(),
                    acquired_at: AT.into(),
                },
                attribution: &json!({"id":stream,"streamId":stream,"at":AT,
                    "modelProviderId":"group::provider","model":"model","role":"chat"}),
                selected_model: None,
                at: AT,
            },
            None,
        )
        .unwrap();
    let args = json!({"path":"a"});
    store
        .prepare_conversation_tool(
            &mut token,
            &ConversationPendingTool {
                tool_call_id: call.into(),
                capability_id: CAPABILITY.into(),
                dispatch_id: format!("dispatch-{call}"),
                message_id: MESSAGE.into(),
                args_digest: peer_protocol::approval_args_digest(&args).unwrap(),
                phase: DispatchPhase::Prepared,
                declared_scopes: Vec::new(),
                admission: None,
                native_process: None,
            },
            AT,
            None,
        )
        .unwrap();
    store
        .dispatch_conversation_tool(&mut token, call, AT, None)
        .unwrap();
    let (grant, result) = facts(call);
    let mut message = json!({
        "id":MESSAGE,"role":"assistant","streamId":stream,"content":"",
        "permissionGrants":[grant],
        "segments":[{"type":"tool-call","toolCallId":call,"tool":"read_file","args":args,"result":result}]
    });
    edit_message(&mut message);
    let history = store
        .read_committed(&conversation, None, log::MAX_BYTES)
        .unwrap();
    store.commit_message(&history, &message, AT, None).unwrap();
    (conversation, token)
}

fn current(store: &ConversationStore, id: &str) -> ConversationExecution {
    store.read_conversation_execution(id).unwrap().unwrap()
}

#[test]
fn adr152_g01_concurrent_scoped_settlement_preserves_both_records() {
    let home = tempfile::tempdir().unwrap();
    let store = ConversationStore::new(home.path());
    let (a, mut token_a) = tool(&store, "call-A", "stream-A", |_| {});
    let (b, mut token_b) = tool(&store, "call-B", "stream-B", |_| {});
    let revision_a = current(&store, &a).revision;
    let revision_b = current(&store, &b).revision;
    let path = |id| {
        home.path()
            .join("conversations")
            .join(format!("{id}.jsonl"))
    };
    let original_a = fs::read(path(&a)).unwrap();
    let original_b = fs::read(path(&b)).unwrap();
    thread::scope(|scope| {
        let other =
            scope.spawn(|| store.settle_conversation_tool(&mut token_b, "call-B", MESSAGE, AT));
        store
            .settle_conversation_tool(&mut token_a, "call-A", MESSAGE, AT)
            .unwrap();
        other.join().unwrap().unwrap();
    });
    let provenance = ToolProvenance::new(home.path());
    for (id, call, stream, revision, body) in [
        (&a, "call-A", "stream-A", revision_a, original_a),
        (&b, "call-B", "stream-B", revision_b, original_b),
    ] {
        let settled = current(&store, id);
        assert_eq!(settled.revision, revision + 1);
        assert!(settled.pending_tools.is_empty());
        assert_eq!(fs::read(path(id)).unwrap(), body);
        let rows = provenance
            .find_for_conversation(id, &[format!("tool-result://{call}")], None)
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["streamId"], stream);
    }
    assert!(
        store
            .settle_conversation_tool(&mut token_a, "call-A", MESSAGE, AT)
            .is_err()
    );
    assert_eq!(current(&store, &a).revision, revision_a + 1);
    assert!(
        !store
            .owns_tool_references(&a, &["tool-result://call-B"])
            .unwrap()
    );
}

#[test]
fn adr152_g02_ownership_dispatch_args_and_grant_mismatches_retain_pending() {
    for field in ["conversation", "stream", "capability", "dispatch", "grant"] {
        let home = tempfile::tempdir().unwrap();
        let store = ConversationStore::new(home.path());
        let (id, mut token) = tool(&store, "call", "stream", |message| match field {
            "stream" => message["streamId"] = json!("foreign"),
            "capability" => {
                message["segments"][0]["result"]["capabilityId"] = json!("local.file.write")
            }
            "dispatch" => message["segments"][0]["args"]["path"] = json!("other"),
            "grant" => {
                message["segments"][0]["result"]["evidence"]["permissionGrantId"] = json!("foreign")
            }
            _ => {}
        });
        let before = current(&store, &id);
        let message = if field == "conversation" {
            "foreign-message"
        } else {
            MESSAGE
        };
        assert_eq!(
            store
                .settle_conversation_tool(&mut token, "call", message, AT)
                .err(),
            Some(StoreError::ExecutionInvalid),
            "{field}"
        );
        assert_eq!(current(&store, &id), before, "{field}");
        assert!(
            !store
                .owns_tool_references(&id, &["tool-result://call"])
                .unwrap()
        );
    }
}

#[test]
fn adr152_g01_recovery_settles_committed_result_once_with_a_corrupt_legacy_path() {
    let home = tempfile::tempdir().unwrap();
    let store = ConversationStore::new(home.path());
    let (id, _original_owner) = tool(&store, "recovery-call", "stream", |_| {});
    let body = home
        .path()
        .join("conversations")
        .join(format!("{id}.jsonl"));
    let original = fs::read(&body).unwrap();
    let plan_directory = home.path().join("goal-plans");
    fs::create_dir(&plan_directory).unwrap();
    let legacy = plan_directory.join("evidence-index.jsonl");
    fs::write(&legacy, b"legacy partial bytes").unwrap();
    drop(store);
    let reopened = ConversationStore::new(home.path());
    let mut recovery = reopened.try_conversation_recovery(&id).unwrap();
    recovery.close_admission(&reopened, AT).unwrap();
    let before = recovery.current(&reopened).unwrap();
    assert_eq!(before.pending_tools[0].phase, DispatchPhase::OutcomeUnknown);
    recovery
        .settle_tool(&reopened, "recovery-call", MESSAGE, AT)
        .unwrap();
    assert_eq!(
        recovery.current(&reopened).unwrap().revision,
        before.revision + 1
    );
    recovery.finish_stop(&reopened, AT).unwrap();
    recovery.commit_usage(&reopened, AT).unwrap();
    drop(recovery);
    let mut again = reopened.try_conversation_recovery(&id).unwrap();
    let recovered = again.current(&reopened).unwrap();
    assert!(recovered.pending_tools.is_empty());
    assert!(recovered.permits_new_run());
    again.close_admission(&reopened, AT).unwrap();
    again.finish_stop(&reopened, AT).unwrap();
    assert!(again.commit_usage(&reopened, AT).unwrap().is_none());
    assert_eq!(again.current(&reopened).unwrap(), recovered);
    assert_eq!(fs::read(body).unwrap(), original);
    assert_eq!(fs::read(legacy).unwrap(), b"legacy partial bytes");
}

#[test]
fn adr152_g01_scope_cost_with_independent_conversation_history() {
    for other_count in [0, 48] {
        let home = tempfile::tempdir().unwrap();
        let store = ConversationStore::new(home.path());
        let mut other_bytes = 0;
        for number in 0..other_count {
            let (id, _) = tool(&store, &format!("other-{number}"), "other", |row| {
                row["content"] = json!("historical record ".repeat(8192));
            });
            other_bytes += fs::metadata(
                home.path()
                    .join("conversations")
                    .join(format!("{id}.jsonl")),
            )
            .unwrap()
            .len();
        }
        let (id, mut token) = tool(&store, "owned", "stream", |_| {});
        let started = Instant::now();
        store
            .settle_conversation_tool(&mut token, "owned", MESSAGE, AT)
            .unwrap();
        let elapsed = started.elapsed();
        let (bytes, _) = store
            .fold_committed(
                &id,
                || 0,
                |count, _, bytes| {
                    *count += bytes;
                    Ok(())
                },
            )
            .unwrap();
        let owned_path = home
            .path()
            .join("conversations")
            .join(format!("{id}.jsonl"));
        assert_eq!(bytes as u64, fs::metadata(owned_path).unwrap().len());
        assert!(
            store
                .owns_tool_references(&id, &["tool-result://owned"])
                .unwrap()
        );
        eprintln!(
            "G01 scope: other_conversations={other_count} other_history_bytes={other_bytes} committed_source_bytes={bytes} settle_us={}",
            elapsed.as_micros()
        );
    }
}
