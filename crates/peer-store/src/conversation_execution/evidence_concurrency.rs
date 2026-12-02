use super::*;
use crate::{
    EvidenceIndexStore, HostToolEvidence, NewConversation, evidence::on_next_evidence_row,
};
use serde_json::json;
use std::{
    fs::{self, File, OpenOptions},
    io::{BufWriter, Write},
    path::Path,
    sync::{Barrier, mpsc},
    thread,
    time::Duration,
};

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

fn register(home: &Path, call: &str, conversation: &str, stream: &str, capability: &str) -> Value {
    let (grant, result) = facts(call);
    EvidenceIndexStore::new(home)
        .register(
            &HostToolEvidence {
                conversation_id: conversation,
                plan_id: None,
                stream_id: Some(stream),
                tool_name: "read_file",
                capability_id: capability,
                tool_call_id: call,
                grant: &grant,
                result: &result,
            },
            None,
        )
        .unwrap()
        .remove(0)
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

fn during_scan<T: Send>(read: impl FnOnce() -> T + Send, change: impl FnOnce()) -> T {
    // Bounded, one-shot barrier so failures before a probe never hang the suite.
    let (scanning, started) = mpsc::sync_channel(1);
    let (resume, released) = mpsc::sync_channel(1);
    thread::scope(|scope| {
        let reader = scope.spawn(move || {
            on_next_evidence_row(move || {
                scanning.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(20)).unwrap();
            });
            read()
        });
        started.recv_timeout(Duration::from_secs(20)).unwrap();
        // Drop the sender on unwind as well, releasing the scoped thread.
        let release = resume;
        change();
        release.send(()).unwrap();
        reader.join().unwrap()
    })
}

fn evidence_path(home: &Path) -> PathBuf {
    home.join("goal-plans/evidence-index.jsonl")
}

fn append_bytes(path: &Path, bytes: &[u8]) {
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(bytes).unwrap();
    file.sync_all().unwrap();
}

fn current(store: &ConversationStore, id: &str) -> ConversationExecution {
    store.read_conversation_execution(id).unwrap().unwrap()
}

#[test]
fn append_and_another_conversation_settle_while_first_settlement_scans() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let store = ConversationStore::new(home);
    let (a, mut token_a) = tool(&store, "call-A", "stream-A", |_| {});
    let (b, mut token_b) = tool(&store, "call-B", "stream-B", |_| {});
    let row_a = register(home, "call-A", &a, "stream-A", CAPABILITY);
    let before = current(&store, &a);
    let body = home.join("conversations").join(format!("{a}.jsonl"));
    let original = fs::read(&body).unwrap();
    let mut row_b = Value::Null;

    during_scan(
        || store.settle_conversation_tool(&mut token_a, "call-A", MESSAGE, AT),
        || {
            row_b = register(home, "call-B", &b, "stream-B", CAPABILITY);
            // Proves the potentially slow Evidence scan holds neither write lock.
            store
                .settle_conversation_tool(&mut token_b, "call-B", MESSAGE, AT)
                .unwrap();
            assert_eq!(current(&store, &a), before);
        },
    )
    .unwrap();

    let settled = current(&store, &a);
    assert!(settled.pending_tools.is_empty());
    assert_eq!(settled.revision, before.revision + 1);
    assert!(current(&store, &b).pending_tools.is_empty());
    assert!(
        store
            .settle_conversation_tool(&mut token_a, "call-A", MESSAGE, AT)
            .is_err()
    );
    assert_eq!(current(&store, &a), settled);
    assert_eq!(fs::read(body).unwrap(), original);
    let evidence = EvidenceIndexStore::new(home);
    assert_eq!(
        evidence
            .find(&["tool-result://call-A".into()], None)
            .unwrap(),
        vec![row_a]
    );
    assert_eq!(
        evidence
            .find(&["tool-result://call-B".into()], None)
            .unwrap(),
        vec![row_b]
    );
}

#[test]
fn find_can_observe_a_key_registered_during_the_scan() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    register(home, "old", "conversation", "stream", CAPABILITY);
    let store = EvidenceIndexStore::new(home);
    let mut row = Value::Null;
    let result = during_scan(
        || store.find(&["tool-result://new".into()], None),
        || row = register(home, "new", "conversation", "stream", CAPABILITY),
    );
    assert_eq!(result.unwrap(), vec![row]);
}

#[test]
fn active_writers_and_multiple_settlements_make_progress_on_a_large_index() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let store = ConversationStore::new(home);
    let path = evidence_path(home);
    fs::create_dir(path.parent().unwrap()).unwrap();
    let mut seed = BufWriter::new(File::create(&path).unwrap());
    let padding = "x".repeat(4096);
    for n in 0..2200 {
        writeln!(
            seed,
            "{}",
            json!({"evidenceRef":format!("seed://{n}"),"createdAt":AT,"bodyPreview":padding})
        )
        .unwrap();
    }
    seed.into_inner().unwrap().sync_all().unwrap();
    assert!(fs::metadata(&path).unwrap().len() > log::MAX_BYTES as u64);

    let workers = (0..4)
        .map(|n| {
            let call = format!("settle-{n}");
            let (id, token) = tool(&store, &call, "settler-stream", |_| {});
            register(home, &call, &id, "settler-stream", CAPABILITY);
            (id, token, call)
        })
        .collect::<Vec<_>>();
    let start = Barrier::new(workers.len() + 3);
    thread::scope(|scope| {
        for n in 0..3 {
            let start = &start;
            scope.spawn(move || {
                start.wait();
                for i in 0..8 {
                    register(
                        home,
                        &format!("writer-{n}-{i}"),
                        "writer",
                        "writer-stream",
                        CAPABILITY,
                    );
                }
            });
        }
        for (id, mut token, call) in workers {
            let (start, store) = (&start, &store);
            scope.spawn(move || {
                start.wait();
                let rows = EvidenceIndexStore::new(home)
                    .find(&[format!("tool-result://{call}")], None)
                    .unwrap();
                assert_eq!(rows[0]["conversationId"], id);
                store
                    .settle_conversation_tool(&mut token, &call, MESSAGE, AT)
                    .unwrap();
                assert!(current(store, &id).pending_tools.is_empty());
            });
        }
    });
    let refs = (0..3)
        .flat_map(|n| (0..8).map(move |i| format!("tool-result://writer-{n}-{i}")))
        .collect::<Vec<_>>();
    assert_eq!(
        EvidenceIndexStore::new(home)
            .find(&refs, None)
            .unwrap()
            .len(),
        refs.len()
    );
}

#[test]
fn truncation_replacement_rewrite_and_conflicting_suffix_retain_pending() {
    for mutation in [
        "truncate",
        "replace",
        "rewrite-and-append",
        "conflict",
        "timestamp-conflict",
        "corrupt",
        "partial",
    ] {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let store = ConversationStore::new(home);
        let (id, mut token) = tool(&store, "call-A", "stream-A", |_| {});
        let row = register(home, "call-A", &id, "stream-A", CAPABILITY);
        let path = evidence_path(home);
        let original = current(&store, &id);
        let error = during_scan(
            || store.settle_conversation_tool(&mut token, "call-A", MESSAGE, AT),
            || {
                match mutation {
                    "truncate" => OpenOptions::new()
                        .write(true)
                        .open(&path)
                        .unwrap()
                        .set_len(0)
                        .unwrap(),
                    "replace" => {
                        let mut new =
                            tempfile::NamedTempFile::new_in(path.parent().unwrap()).unwrap();
                        // Same bytes and modification time must still be a different file.
                        let modified = fs::metadata(&path).unwrap().modified().unwrap();
                        new.write_all(&fs::read(&path).unwrap()).unwrap();
                        new.as_file().set_modified(modified).unwrap();
                        if let Err(error) = new.persist(&path) {
                            #[cfg(not(windows))]
                            panic!("atomic replacement failed: {error}");
                            #[cfg(windows)]
                            {
                                // Some Windows volumes require the open target to
                                // move aside before the rename can bind the new file.
                                fs::rename(&path, path.with_extension("old")).unwrap();
                                error.file.persist(&path).unwrap();
                            }
                        }
                    }
                    "rewrite-and-append" => {
                        let mut changed = row.clone();
                        changed["streamId"] = json!("stream-Z");
                        let mut file = OpenOptions::new().write(true).open(&path).unwrap();
                        writeln!(file, "{changed}").unwrap();
                        drop(file);
                        register(home, "call-B", "other", "stream-B", CAPABILITY);
                    }
                    "conflict" => {
                        let mut conflict = row.clone();
                        conflict["conversationId"] = json!("foreign");
                        let escaped = conflict
                            .to_string()
                            .replace("tool-result://call-A", "tool-result://call-\\u0041");
                        append_bytes(&path, format!("{escaped}\n").as_bytes());
                    }
                    "timestamp-conflict" => {
                        let mut conflict = row.clone();
                        conflict["createdAt"] = json!("2026-11-18T00:01:00.000Z");
                        append_bytes(&path, format!("{conflict}\n").as_bytes());
                    }
                    "corrupt" => append_bytes(&path, b"{unrelated broken json}\n"),
                    "partial" => append_bytes(&path, br#"{"evidenceRef":"unrelated""#),
                    _ => unreachable!(),
                }
            },
        )
        .err();
        assert_eq!(
            error,
            Some(match mutation {
                "conflict" | "timestamp-conflict" => StoreError::EvidenceInvalid,
                "corrupt" | "partial" => StoreError::HistoryCorrupt,
                _ => StoreError::VersionChanged,
            }),
            "{mutation}"
        );
        assert_eq!(current(&store, &id), original, "{mutation}");
    }
}

#[test]
fn ownership_dispatch_args_and_grant_mismatches_retain_pending() {
    for field in ["conversation", "stream", "capability", "dispatch", "grant"] {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let store = ConversationStore::new(home);
        let (id, mut token) = tool(&store, "call", "stream", |message| match field {
            "dispatch" => message["segments"][0]["args"]["path"] = json!("other"),
            "grant" => {
                message["segments"][0]["result"]["evidence"]["permissionGrantId"] =
                    json!("foreign");
            }
            _ => {}
        });
        let before = current(&store, &id);
        register(
            home,
            "call",
            if field == "conversation" {
                "foreign"
            } else {
                &id
            },
            if field == "stream" {
                "foreign"
            } else {
                "stream"
            },
            if field == "capability" {
                "local.file.write"
            } else {
                CAPABILITY
            },
        );
        let expected = if matches!(field, "dispatch" | "grant") {
            StoreError::ExecutionInvalid
        } else {
            StoreError::EvidenceInvalid
        };
        assert_eq!(
            store
                .settle_conversation_tool(&mut token, "call", MESSAGE, AT)
                .err(),
            Some(expected),
            "{field}"
        );
        assert_eq!(current(&store, &id), before, "{field}");
    }
}

#[test]
fn recovery_settles_existing_result_once_during_an_unrelated_append() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let store = ConversationStore::new(home);
    let (id, _original_owner) = tool(&store, "recovery-call", "stream", |_| {});
    register(home, "recovery-call", &id, "stream", CAPABILITY);
    let body = home.join("conversations").join(format!("{id}.jsonl"));
    let original = fs::read(&body).unwrap();
    drop(store);

    let reopened = ConversationStore::new(home);
    let mut recovery = reopened.try_conversation_recovery(&id).unwrap();
    recovery.close_admission(&reopened, AT).unwrap();
    let before = recovery.current(&reopened).unwrap();
    assert_eq!(before.pending_tools[0].phase, DispatchPhase::OutcomeUnknown);
    during_scan(
        || recovery.settle_tool(&reopened, "recovery-call", MESSAGE, AT),
        || {
            register(
                home,
                "other-call",
                "other-conversation",
                "other-stream",
                CAPABILITY,
            );
        },
    )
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
}
