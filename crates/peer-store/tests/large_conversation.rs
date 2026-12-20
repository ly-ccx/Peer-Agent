#[path = "support/kxt_history.rs"]
mod kxt_history;

use kxt_history::{AT, CONVERSATION};
use peer_store::{ConversationStore, StoreError};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path};

const MIB: usize = 1024 * 1024;

fn write_rows(directory: &Path, id: &str, count: usize, value: &Value) {
    let mut file = fs::File::create(directory.join(format!("{id}.jsonl"))).unwrap();
    for i in 0..count {
        writeln!(
            file,
            "{}",
            json!({
                "id": format!("old-{i}"), "role":"assistant", "kind":"agent_turn", "payload": value
            })
        )
        .unwrap();
    }
    fs::write(
        directory.join("index.jsonl"),
        format!(
            "{}\n",
            json!({"id":id,"messageCount":count,"contentRevision":count})
        ),
    )
    .unwrap();
}

fn finish_reply(store: &ConversationStore, id: &str, suffix: &str) {
    let reply_id = format!("reply-turn-{suffix}");
    let receipt = store
        .append_message_idempotent(
            id,
            &json!({"id":reply_id,"role":"assistant","kind":"agent_reply","content":"draft"}),
            AT,
            None,
        )
        .unwrap();
    let stream = store
        .patch_stream_message(
            &receipt.snapshot,
            &reply_id,
            &json!({"content":"streamed"}),
            AT,
            None,
        )
        .unwrap();
    assert_eq!(
        stream.history.excluded_from_message_id.as_deref(),
        Some(reply_id.as_str())
    );
    let committed = store
        .commit_terminal_message(
            &stream,
            &reply_id,
            &json!({"content":"durable terminal","interrupted":false}),
            AT,
            None,
        )
        .unwrap();
    let history = store.read_execution_history(id).unwrap();
    assert_eq!(committed.snapshot.source_revision, history.source_revision);
    assert_eq!(
        history.history.messages.last().unwrap()["content"],
        "durable terminal"
    );
    assert!(history.history.excluded_from_message_id.is_none());
}

#[test]
fn exact_kxt_budget_boundary_accepts_append_terminal_and_compaction() {
    let root = tempfile::tempdir().unwrap();
    kxt_history::seed_conversation(root.path(), CONVERSATION, json!({"role":"project_agent"}));
    assert_eq!(
        kxt_history::INDEX_BYTES + kxt_history::BODY_BYTES,
        8_389_676
    );
    let store = ConversationStore::new(root.path());
    assert_eq!(
        store
            .read_committed(CONVERSATION, None, 8 * MIB)
            .unwrap_err(),
        StoreError::HistoryLimit
    );
    finish_reply(&store, CONVERSATION, "kxt");
    let marker = json!({
        "id":"compact-kxt","role":"user","content":"continuity",
        "_compaction":{"summary":"continuity","historySelection":{
            "version":1,"compactionEpoch":1,"retainedMessageIds":["kxt-retained-user"]
        }}
    });
    store
        .append_message_idempotent(CONVERSATION, &marker, AT, None)
        .unwrap();
    let execution = store.read_execution_history(CONVERSATION).unwrap();
    assert!(
        execution
            .history
            .messages
            .iter()
            .any(|row| row["id"] == "kxt-retained-user")
    );
    assert_eq!(execution.history.messages.last().unwrap(), &marker);
    assert_eq!(
        store.read_metadata(CONVERSATION).unwrap().metadata.unwrap()["messageCount"],
        kxt_history::ROWS + 2
    );
}

#[test]
fn independently_crosses_body_bytes_nodes_lines_and_index_budgets() {
    for (name, rows, payload) in [
        ("bytes", 64, json!("x".repeat(151_000))),
        ("nodes", 76, json!(vec![0; 1000])),
        ("lines", 4200, Value::Null),
        ("large-index", 1, Value::Null),
    ] {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("conversations");
        fs::create_dir(&directory).unwrap();
        write_rows(&directory, name, rows, &payload);
        if name == "large-index" {
            let mut index = fs::OpenOptions::new()
                .append(true)
                .open(directory.join("index.jsonl"))
                .unwrap();
            let padding = "x".repeat(2048);
            for i in 0..4200 {
                writeln!(
                    index,
                    "{{\"id\":\"unrelated-{i}\",\"padding\":\"{padding}\"}}"
                )
                .unwrap();
            }
        }
        let store = ConversationStore::new(root.path());
        finish_reply(&store, name, name);
        let meta = store.read_metadata(name).unwrap().metadata.unwrap();
        assert_eq!(meta["messageCount"], rows + 1, "{name}");
        assert_eq!(meta["contentRevision"], rows + 2, "{name}");
        if name == "large-index" {
            assert!(fs::metadata(directory.join("index.jsonl")).unwrap().len() > (8 * MIB) as u64);
            assert!(
                store
                    .read_metadata("unrelated-4199")
                    .unwrap()
                    .metadata
                    .is_some()
            );
        }
        let classic = json!({"id":"classic","role":"assistant","content":"metadata receipt"});
        assert_eq!(
            store
                .append_classic_message(name, &classic)
                .unwrap()
                .unwrap()["messageCount"],
            rows + 2
        );
    }
}

#[test]
fn incomplete_or_unbounded_records_fail_closed_without_mutation() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("conversations");
    fs::create_dir(&directory).unwrap();
    let id = "guardrails";
    write_rows(&directory, id, 1, &Value::Null);
    let body = directory.join(format!("{id}.jsonl"));
    let index = directory.join("index.jsonl");
    let index_bytes = fs::read(&index).unwrap();
    let store = ConversationStore::new(root.path());
    let candidate = json!({"id":"after","role":"user","content":"valid"});
    for (row, error) in [
        (
            format!("{{\"id\":\"x\",\"value\":\"{}\"}}\n", "x".repeat(8 * MIB)),
            StoreError::HistoryLimit,
        ),
        (
            format!(
                "{{\"id\":\"x\",\"n\":{}0{}}}\n",
                "[".repeat(65),
                "]".repeat(65)
            ),
            StoreError::HistoryLimit,
        ),
        (
            format!("{{\"id\":\"x\",\"n\":[{}0]}}\n", "0,".repeat(65_536)),
            StoreError::HistoryLimit,
        ),
        ("{invalid}\n".into(), StoreError::HistoryCorrupt),
        ("{\"role\":\"user\"}\n".into(), StoreError::HistoryCorrupt),
        ("{\"id\":\"incomplete\"}".into(), StoreError::HistoryCorrupt),
    ] {
        fs::write(&body, &row).unwrap();
        assert_eq!(
            store
                .append_message_idempotent(id, &candidate, AT, None)
                .unwrap_err(),
            error
        );
        assert_eq!(fs::read(&body).unwrap(), row.as_bytes());
        assert_eq!(fs::read(&index).unwrap(), index_bytes);
    }
}

#[test]
fn one_count_repair_preserves_body_and_proves_the_original_candidate() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("conversations");
    fs::create_dir(&directory).unwrap();
    let id = "reconcile";
    write_rows(&directory, id, 4200, &Value::Null);
    let store = ConversationStore::new(root.path());
    let body = directory.join(format!("{id}.jsonl"));
    let index = directory.join("index.jsonl");
    let original_index = fs::read(&index).unwrap();
    let candidate = json!({"id":"already-written","role":"user","content":"durable before index"});
    let mut file = fs::OpenOptions::new().append(true).open(&body).unwrap();
    writeln!(file, "{candidate}").unwrap();
    file.sync_all().unwrap();
    drop(file);
    let original_body = fs::read(&body).unwrap();

    let wrong = json!({"id":"already-written","role":"user","content":"conflict"});
    assert_eq!(
        store
            .append_message_idempotent(id, &wrong, AT, None)
            .unwrap_err(),
        StoreError::VersionChanged
    );
    assert_eq!(fs::read(&index).unwrap(), original_index);

    let first = store
        .append_message_idempotent(id, &candidate, AT, None)
        .unwrap();
    assert!(first.already_committed);
    assert_eq!(first.snapshot.history.content_revision, 4201);
    let retry = store
        .append_message_idempotent(id, &candidate, AT, None)
        .unwrap();
    assert!(retry.already_committed);
    assert_eq!(
        retry.snapshot.source_revision,
        first.snapshot.source_revision
    );
    assert_eq!(fs::read(&body).unwrap(), original_body);

    // Missing rows and stream markers block repair with all sources intact.
    let new = json!({"id":"new","role":"user","content":"next"});
    let mut meta = store.read_metadata(id).unwrap().metadata.unwrap();
    meta["messageCount"] = json!(4202);
    fs::write(&index, format!("{meta}\n")).unwrap();
    assert_eq!(
        store
            .append_message_idempotent(id, &new, AT, None)
            .unwrap_err(),
        StoreError::HistoryMissing
    );
    meta["messageCount"] = json!(4200);
    fs::write(&index, format!("{meta}\n")).unwrap();
    let stream = directory.join(format!("{id}.stream.json"));
    let index_before = fs::read(&index).unwrap();
    for (marker, error) in [
        (
            json!({"version":1, "conversationId":id, "messageId":"old-0", "patch":{}}),
            StoreError::StreamStateInvalid,
        ),
        (
            json!({"version":1, "conversationId":id, "messageId":"missing", "patch":{}}),
            StoreError::StreamTargetMissing,
        ),
        (json!({"version":42}), StoreError::StreamStateInvalid),
    ] {
        fs::write(&stream, marker.to_string()).unwrap();
        assert_eq!(
            store
                .append_message_idempotent(id, &new, AT, None)
                .unwrap_err(),
            error
        );
        assert_eq!(fs::read_to_string(&stream).unwrap(), marker.to_string());
        assert_eq!(fs::read(&index).unwrap(), index_before);
        assert_eq!(fs::read(&body).unwrap(), original_body);
    }
    fs::remove_file(&stream).unwrap();
    let appended = store.append_message_idempotent(id, &new, AT, None).unwrap();
    assert!(!appended.already_committed);
    assert_eq!(appended.snapshot.history.content_revision, 4203);
    // The repaired legacy prefix exceeds the rotation threshold. The next
    // commit must leave that alias immutable and land in the new hot segment.
    assert_eq!(fs::read(&body).unwrap(), original_body);
    assert_eq!(
        fs::read(directory.join(id).join("seg-000001.jsonl")).unwrap(),
        original_body
    );
    let hot = fs::read(directory.join(id).join("active.jsonl")).unwrap();
    let written: Value = serde_json::from_slice(&hot).unwrap();
    assert_eq!(written, new);
}

#[test]
fn execution_window_preserves_compaction_origins_and_keeps_tool_pairs_together() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("conversations");
    fs::create_dir(&directory).unwrap();
    let id = "paired";
    let mut body = fs::File::create(directory.join(format!("{id}.jsonl"))).unwrap();
    let oversized_for_tail = "x".repeat(5 * MIB);
    let rows = [
        json!({"id":"retained","role":"user","content":"retained input"}),
        json!({"id":"compact-pairs","role":"user","content":"continuity","_compaction":{
            "summary":"continuity","historySelection":{"version":1,"compactionEpoch":1,"retainedMessageIds":["retained"]}
        }}),
        json!({"id":"old-assistant","role":"assistant","content":oversized_for_tail}),
        json!({"id":"old-result","role":"tool","toolCallId":"old","content":"already archived"}),
        json!({"id":"recent-user","role":"user","content":"recent task"}),
        json!({"id":"recent-assistant","role":"assistant","content":oversized_for_tail}),
        json!({"id":"recent-result","role":"tool","toolCallId":"recent","content":"result"}),
    ];
    for row in &rows {
        writeln!(body, "{row}").unwrap();
    }
    fs::write(
        directory.join("index.jsonl"),
        format!("{{\"id\":\"{id}\",\"contentRevision\":7,\"messageCount\":7}}\n"),
    )
    .unwrap();
    let store = ConversationStore::new(root.path());
    let snapshot = store.read_execution_history(id).unwrap();
    assert_eq!(
        snapshot
            .history
            .messages
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "retained",
            "compact-pairs",
            "recent-user",
            "recent-assistant",
            "recent-result"
        ],
    );
    assert_eq!(
        store
            .read_committed_message(id, "old-result")
            .unwrap()
            .history
            .messages,
        [rows[3].clone()],
    );
}

#[test]
fn marker_and_retained_origin_share_the_4096_row_execution_budget() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("conversations");
    fs::create_dir(&dir).unwrap();
    let mut body = fs::File::create(dir.join("budget.jsonl")).unwrap();
    for row in [
        json!({"id":"origin","role":"user","content":"source"}),
        json!({"id":"marker","role":"user","content":"summary","_compaction":{"summary":"summary","historySelection":{
            "version":1,"compactionEpoch":1,"retainedMessageIds":["origin"]}}}),
    ] {
        writeln!(body, "{row}").unwrap();
    }
    for n in 0..4096 {
        writeln!(
            body,
            "{}",
            json!({"id":format!("tail-{n}"),"role":"user","content":"x"})
        )
        .unwrap();
    }
    fs::write(
        dir.join("index.jsonl"),
        "{\"id\":\"budget\",\"contentRevision\":1,\"messageCount\":4098}\n",
    )
    .unwrap();
    let rows = ConversationStore::new(root.path())
        .read_execution_history("budget")
        .unwrap()
        .history
        .messages;
    assert_eq!(rows.len(), 4096);
    for (i, id) in [
        (0, "origin"),
        (1, "marker"),
        (2, "tail-2"),
        (4095, "tail-4095"),
    ] {
        assert_eq!(rows[i]["id"], id);
    }
}

#[test]
fn oversized_prefix_falls_back_and_keeps_oldest_identity() {
    let root = tempfile::tempdir().unwrap();
    let store = ConversationStore::new(root.path());
    let directory = root.path().join("conversations");
    fs::create_dir_all(&directory).unwrap();
    write_rows(&directory, CONVERSATION, 8193, &json!("old"));
    let appended = store
        .append_message_idempotent(
            CONVERSATION,
            &json!({"id":"after-limit","role":"assistant","content":"ok"}),
            AT,
            None,
        )
        .unwrap();
    assert_eq!(appended.snapshot.history.content_revision, 8194);
    assert_eq!(
        store
            .append_message_idempotent(
                CONVERSATION,
                &json!({"id":"old-0","role":"assistant","content":"collision"}),
                AT,
                None
            )
            .unwrap_err(),
        StoreError::VersionChanged
    );
}
