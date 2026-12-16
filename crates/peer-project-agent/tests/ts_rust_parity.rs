use peer_project_agent::{
    ConversationSearchDocument, ConversationSearchIndex, InteractiveResultStore, MemoryItem,
    PublishInteractiveRequest, STALL_WINDOW_MS, SameCauseAssessment, StallAssessment,
    WatchSessionFacts, assess_same_cause, assess_stall, build_cleanup_expected_digest,
    collect_conversation_search_documents, memory_conflict_decision, normalize_user_upload,
    stable_failure_class,
};
use peer_protocol::interactive_result::{
    InteractiveAvailability, InteractiveOwner, InteractiveResultReference, InteractiveResultSource,
};
use peer_store::{
    InteractiveCleanupRequest, read_interactive_cleanup_receipt, read_interactive_result,
};
use serde_json::{Map, Value, json};
use tempfile::tempdir;

// Frozen outputs from runtime-node before retirement (ae7344e37, search 7593c0ac5).
// Keep the Cargo test target stable for callers. No JS runtime or private data required.
fn golden(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap()
}

#[test]
fn ts_rust_parity_interactive_results_cross_read_write_and_cleanup() {
    let dir = tempdir().unwrap();
    let data_home = dir.path();
    let checkout = tempdir().unwrap();
    let host = peer_project_agent::NativeProjectHost::new(data_home, "parity", Some(1)).unwrap();
    let (entry, profile) = host
        .bind_workspace(checkout.path(), Some("Parity Bot"))
        .unwrap();
    let ws_id = entry.workspace_id.as_str();
    let logical = host.logical_main(&profile).unwrap();
    let conv_id = logical.as_str();
    // Keep the original TS payload, content digest and receipts. Only its
    // owner coordinates are rebound to this isolated live registration.
    let operation = |w: &str, l: &str| {
        peer_protocol::interactive_result::interactive_json_digest(
            &json!([{"workspaceId":w,"conversationId":l},"conv-worker-ts","call-ts-pub-1"]),
        )
        .unwrap()
    };
    let scoped = |raw: &str| {
        raw.replace("ws-parity-1", ws_id)
            .replace("conv-parity-1", conv_id)
            .replace(
                &operation("ws-parity-1", "conv-parity-1"),
                &operation(ws_id, conv_id),
            )
    };

    let store = InteractiveResultStore::new(data_home);
    let owner = InteractiveOwner {
        workspace_id: ws_id.into(),
        conversation_id: conv_id.into(),
    };

    // Rust writer, independent store reader and historical content digest.
    let rust_pub = store
        .commit_publication(
            &PublishInteractiveRequest {
                owner: owner.clone(),
                source: InteractiveResultSource {
                    conversation_id: "conv-worker-rust".into(),
                    plan_id: "plan-rust-1".into(),
                    session_id: "sess-rust-1".into(),
                    tool_call_id: "call-rust-pub-1".into(),
                    execution_epoch: Some("epoch-rust-1".into()),
                },
                publication_kind: "create".into(),
                base: None,
                title: "Rust Latency Chart".into(),
                text_fallback: "p50 = 12ms\np95 = 24ms".into(),
                program: "root = Text(\"p50=12ms\")".into(),
                bindings: json!({"p50": 12, "p95": 24}),
                provenance: vec![],
                data_level: "D1_internal".into(),
                grant_id: "grant-rust-1".into(),
                stream_id: None,
            },
            true,
        )
        .unwrap();
    let reconciled = store.reconcile_pending(&owner).unwrap();
    assert_eq!(reconciled.len(), 1);
    let rust_ref: InteractiveResultReference =
        serde_json::from_value(rust_pub["reference"].clone()).unwrap();
    let rust_read_a = read_interactive_result(data_home, &rust_ref).unwrap();
    assert_eq!(rust_read_a.availability, InteractiveAvailability::Available);
    let hash = "348eeead46b740d74277d08ba0110b5e9a496d83e31a130c130d216922670b32";
    assert_eq!(rust_ref.content_version, format!("sha256:{hash}"));
    assert_eq!(
        rust_read_a.locator,
        format!(
            "interactive-result://{ws_id}/{conv_id}/{}/{hash}",
            rust_ref.result_id
        )
    );
    assert_eq!(rust_read_a.title, "Rust Latency Chart");
    assert_eq!(rust_read_a.text_fallback.text, "p50 = 12ms\np95 = 24ms");
    assert_eq!(rust_read_a.data_level.as_deref(), Some("D1_internal"));
    assert_eq!(rust_read_a.library_version.as_deref(), Some("1.0.0"));

    // Import a real legacy writer's rows, independent of the Rust encoder.
    let database = data_home
        .join("project-runtime")
        .join(ws_id)
        .join("interactive-results/store.sqlite");
    rusqlite::Connection::open(database)
        .unwrap()
        .execute_batch(&scoped(include_str!("fixtures/legacy/publication.sql")))
        .unwrap();
    let ts_write = golden(&scoped(include_str!("fixtures/legacy/publication.json")));
    let ts_ref: InteractiveResultReference =
        serde_json::from_value(ts_write["reference"].clone()).unwrap();
    let rust_read_ts = read_interactive_result(data_home, &ts_ref).unwrap();
    assert_eq!(
        rust_read_ts.availability,
        InteractiveAvailability::Available
    );
    assert_eq!(rust_read_ts.locator, ts_write["locator"].as_str().unwrap());
    assert_eq!(rust_read_ts.title, ts_write["title"].as_str().unwrap());
    assert_eq!(
        rust_read_ts.text_fallback.text,
        ts_write["textFallback"].as_str().unwrap()
    );
    assert_eq!(
        rust_read_ts.data_level.as_deref(),
        ts_write["dataLevel"].as_str()
    );
    let rust_store_version = store.get_version(&ts_ref, false).unwrap();
    assert_eq!(rust_store_version["publicationStatus"], "published");
    assert_eq!(rust_store_version["content"]["title"], "TS Matrix Result");

    // Verify the persisted tombstone and receipt through the read-only API.
    let expected_digest = build_cleanup_expected_digest(&rust_ref, "parity-clean").unwrap();
    let cleaned_at = "2026-11-20T12:00:00.000Z";
    let rust_receipt = store
        .cleanup_result(
            &rust_ref,
            "req-parity-clean",
            &expected_digest,
            cleaned_at,
            true,
        )
        .unwrap();

    let rust_cleaned = read_interactive_result(data_home, &rust_ref).unwrap();
    assert_eq!(rust_cleaned.availability, InteractiveAvailability::Cleaned);
    assert_eq!(
        rust_cleaned.text_fallback.text,
        rust_read_a.text_fallback.text
    );
    let cleanup_req = InteractiveCleanupRequest::parse(
        json!({
            "op": "receipt",
            "kind": "result",
            "target": rust_ref,
            "requestId": "req-parity-clean",
            "expectedDigest": expected_digest,
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let rust_verified_receipt = read_interactive_cleanup_receipt(data_home, &cleanup_req).unwrap();
    let receipt = golden(&rust_verified_receipt.unwrap());
    assert_eq!(receipt["receiptDigest"], rust_receipt["receiptDigest"]);
    assert!(receipt["receiptDigest"].is_string());
    assert_eq!(receipt["requestId"], "req-parity-clean");
    assert_eq!(receipt["expectedDigest"], expected_digest);
    assert_eq!(receipt["cleanedAt"], cleaned_at);
    assert_eq!(receipt["versions"].as_array().unwrap().len(), 1);
    assert_eq!(
        receipt["versions"][0]["textFallback"],
        rust_cleaned.text_fallback.text
    );
}

#[test]
fn ts_rust_parity_input_attachments_validation_and_limits() {
    let oversized_text = "x".repeat(512 * 1024 + 1);
    let vectors = vec![
        // Valid PNG image upload
        json!({
            "id": "att-1",
            "name": "shot.png",
            "mimeType": "image/png",
            "size": 8,
            "kind": "image",
            "dataUrl": "data:image/png;base64,iVBORw0KGgo="
        }),
        // Valid UTF-8 text upload with whitespace tokens
        json!({
            "id": "  att-txt  ",
            "name": "notes.md",
            "mimeType": "text/markdown",
            "size": 17,
            "kind": "text",
            "text": "部署说明 & status"
        }),
        // Valid unsupported file metadata
        json!({
            "id": "att-bin",
            "name": "archive.bin",
            "mimeType": "application/octet-stream",
            "size": 1024,
            "kind": "unsupported"
        }),
        // Invalid: MIME mismatch between mimeType and dataUrl header
        json!({
            "id": "att-bad-mime",
            "name": "fake.jpg",
            "mimeType": "image/jpeg",
            "size": 8,
            "kind": "image",
            "dataUrl": "data:image/png;base64,iVBORw0KGgo="
        }),
        // Invalid: base64 length not divisible by 4
        json!({
            "id": "att-bad-b64",
            "name": "bad.png",
            "mimeType": "image/png",
            "size": 5,
            "kind": "image",
            "dataUrl": "data:image/png;base64,iVBORw0"
        }),
        // Invalid: text exceeding 512 KiB
        json!({
            "id": "att-too-big",
            "name": "big.txt",
            "mimeType": "text/plain",
            "size": oversized_text.len(),
            "kind": "text",
            "text": oversized_text
        }),
        // Invalid: negative size
        json!({
            "id": "att-neg",
            "name": "neg.txt",
            "mimeType": "text/plain",
            "size": -1,
            "kind": "text",
            "text": "hi"
        }),
        // Invalid: unsupported kind "video"
        json!({
            "id": "att-vid",
            "name": "clip.mp4",
            "mimeType": "video/mp4",
            "size": 100,
            "kind": "video"
        }),
        // Invalid: non-string text payload
        json!({
            "id": "att-nonstr",
            "name": "obj.txt",
            "mimeType": "text/plain",
            "size": 4,
            "kind": "text",
            "text": 1234
        }),
    ];

    let ts_results = golden(include_str!("fixtures/legacy/uploads.json"));
    let ts_arr = ts_results.as_array().unwrap();
    assert_eq!(ts_arr.len(), vectors.len());

    for (idx, (vec_item, ts_res)) in vectors.iter().zip(ts_arr.iter()).enumerate() {
        let rust_res = normalize_user_upload(vec_item);
        let ts_ok = ts_res["ok"].as_bool().unwrap();
        assert_eq!(
            ts_ok,
            rust_res.is_ok(),
            "vector {idx} accept/reject mismatch: ts={ts_res:?}, rust={rust_res:?}"
        );
        if let Ok(rust_val) = rust_res {
            assert_eq!(
                rust_val, ts_res["value"],
                "vector {idx} normalized output mismatch"
            );
        }
    }
}

#[test]
fn ts_rust_parity_conversation_search_index_ranking_and_collection() {
    let bots = vec![
        json!({
            "workspaceId": "ws-alpha",
            "profile": { "displayName": "Alpha" },
            "preview": "Primary service bot",
            "lastActiveAt": "2026-11-20T10:00:00.000Z"
        }),
        json!({
            "workspaceId": "ws-beta",
            "profile": { "displayName": "AlphaOps" },
            "preview": "Secondary staging ops",
            "lastActiveAt": "2026-11-20T10:05:00.000Z"
        }),
    ];
    let msg_entries = [
        (
            "ws-alpha",
            json!({
                "id": "m-vis-1",
                "role": "user",
                "kind": "user_input",
                "content": "检查部署日志以及 Alpha 配置",
                "createdAt": "2026-11-20T09:30:00.000Z"
            }),
        ),
        (
            "ws-beta",
            json!({
                "id": "m-vis-2",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Confirmed staging rollout日志一切正常",
                "createdAt": "2026-11-20T09:40:00.000Z"
            }),
        ),
        (
            "ws-alpha",
            json!({
                "id": "m-hidden-turn",
                "role": "assistant",
                "kind": "agent_turn",
                "content": "Internal trace Alpha staging",
                "createdAt": "2026-11-20T09:50:00.000Z"
            }),
        ),
        (
            "ws-alpha",
            json!({
                "id": "m-hidden-comp",
                "role": "system",
                "kind": "compaction",
                "content": "Compaction Alpha",
                "createdAt": "2026-11-20T09:51:00.000Z"
            }),
        ),
    ];
    let tasks = vec![json!({
        "workspaceId": "ws-alpha",
        "sessionId": "sess-1",
        "title": "Audit Alpha deployment pipeline",
        "updatedAt": "2026-11-20T09:55:00.000Z"
    })];
    let memories = vec![
        MemoryItem {
            id: "mem-active-1".into(),
            scope: "project".into(),
            kind: "fact".into(),
            text: "Use staging endpoint before production".into(),
            trust: "stated".into(),
            source_refs: vec!["m-vis-1".into()],
            pinned: false,
            status: "active".into(),
            confirmed_count: 1,
            created_at: "2026-11-20T09:10:00.000Z".into(),
            updated_at: "2026-11-20T09:10:00.000Z".into(),
            last_used_at: None,
            workspace_id: Some("ws-alpha".into()),
            anchor_message_id: None,
            forget_reason: None,
            expires_at: None,
            topic_key: None,
            topic_value: None,
            file_anchors: None,
            needs_reverify: None,
            conflict_id: None,
            superseded_by: None,
            maintenance_reason: None,
            conflicts_with: None,
            extra: Map::new(),
        },
        MemoryItem {
            id: "mem-forgotten-1".into(),
            scope: "project".into(),
            kind: "fact".into(),
            text: "Obsolete staging endpoint".into(),
            trust: "stated".into(),
            source_refs: vec!["m-vis-1".into()],
            pinned: false,
            status: "forgotten".into(),
            confirmed_count: 1,
            created_at: "2026-11-20T08:00:00.000Z".into(),
            updated_at: "2026-11-20T08:00:00.000Z".into(),
            last_used_at: None,
            workspace_id: Some("ws-alpha".into()),
            anchor_message_id: None,
            forget_reason: Some("superseded".into()),
            expires_at: None,
            topic_key: None,
            topic_value: None,
            file_anchors: None,
            needs_reverify: None,
            conflict_id: None,
            superseded_by: None,
            maintenance_reason: None,
            conflicts_with: None,
            extra: Map::new(),
        },
    ];

    let sync_doc_json = json!({
        "id": "task:ws-beta:sess-sync",
        "kind": "task",
        "workspaceId": "ws-beta",
        "title": "Sync staging probe",
        "text": "Sync staging probe",
        "sessionId": "sess-sync",
        "updatedAt": "2026-11-20T11:00:00.000Z"
    });
    let sync_doc_rust: ConversationSearchDocument =
        serde_json::from_value(sync_doc_json.clone()).unwrap();

    let queries = ["Alpha", "alp", "日志", "部署日志", "staging", ""];
    let expected = golden(include_str!("fixtures/legacy/search.json"));
    let msg_refs: Vec<(&str, &Value)> = msg_entries.iter().map(|(ws, m)| (*ws, m)).collect();
    let docs = collect_conversation_search_documents(&bots, &msg_refs, &tasks, &memories);
    let rust_doc_ids: Vec<&str> = docs.iter().map(|d| d.id.as_str()).collect();
    let ts_doc_ids: Vec<&str> = expected["docIds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(rust_doc_ids, ts_doc_ids);

    let idx = ConversationSearchIndex::open_in_memory().unwrap();
    idx.rebuild(&docs).unwrap();
    for q in queries {
        let rust_hits = idx.search(q, None, None, 50).unwrap();
        let rust_val = serde_json::to_value(&rust_hits).unwrap();
        assert_eq!(
            rust_val, expected["initialHits"][q],
            "search ranking/hit parity mismatch for query {q:?}"
        );
    }

    let mut synced_docs: Vec<ConversationSearchDocument> = docs
        .into_iter()
        .filter(|d| d.id != "memory:mem-active-1")
        .collect();
    synced_docs.push(sync_doc_rust);
    idx.sync(&synced_docs).unwrap();
    assert_eq!(
        idx.size().unwrap(),
        expected["size"].as_u64().unwrap() as usize
    );
    let after_sync = serde_json::to_value(idx.search("staging", None, None, 50).unwrap()).unwrap();
    assert_eq!(after_sync, expected["afterSync"]);
}

fn mem_fixture(
    id: &str,
    scope: &str,
    workspace_id: Option<&str>,
    status: &str,
    trust: &str,
    created_at: &str,
    topic: Option<(&str, &str)>,
) -> MemoryItem {
    let (topic_key, topic_value) = match topic {
        Some((k, v)) => (Some(k.to_owned()), Some(v.to_owned())),
        None => (None, None),
    };
    MemoryItem {
        id: id.into(),
        scope: scope.into(),
        kind: if scope == "user" {
            "preference".into()
        } else {
            "fact".into()
        },
        text: format!("Memory {id}"),
        trust: trust.into(),
        source_refs: vec!["ev-1".into()],
        pinned: false,
        status: status.into(),
        confirmed_count: 1,
        created_at: created_at.into(),
        updated_at: created_at.into(),
        last_used_at: None,
        workspace_id: workspace_id.map(str::to_owned),
        anchor_message_id: None,
        forget_reason: None,
        expires_at: None,
        topic_key,
        topic_value,
        file_anchors: None,
        needs_reverify: None,
        conflict_id: None,
        superseded_by: None,
        maintenance_reason: None,
        conflicts_with: None,
        extra: Map::new(),
    }
}

#[test]
fn ts_rust_parity_memory_conflict_and_watchdog_same_cause() {
    // Part 1: Memory conflict & supersession decision parity
    let existing = vec![
        mem_fixture(
            "m-old-proj",
            "project",
            Some("ws-1"),
            "active",
            "verified",
            "2026-11-20T09:00:00.000Z",
            Some(("pkg_mgr", "npm")),
        ),
        mem_fixture(
            "m-newer-proj",
            "project",
            Some("ws-1"),
            "active",
            "stated",
            "2026-11-20T11:00:00.000Z",
            Some(("pkg_mgr", "bun")),
        ),
        mem_fixture(
            "m-other-ws",
            "project",
            Some("ws-2"),
            "active",
            "stated",
            "2026-11-20T08:00:00.000Z",
            Some(("pkg_mgr", "yarn")),
        ),
        mem_fixture(
            "m-same-val",
            "project",
            Some("ws-1"),
            "active",
            "stated",
            "2026-11-20T08:00:00.000Z",
            Some(("pkg_mgr", "pnpm")),
        ),
        mem_fixture(
            "m-forgotten",
            "project",
            Some("ws-1"),
            "forgotten",
            "stated",
            "2026-11-20T08:00:00.000Z",
            Some(("pkg_mgr", "npm")),
        ),
        mem_fixture(
            "u-old",
            "user",
            None,
            "conflicted",
            "stated",
            "2026-11-20T08:00:00.000Z",
            Some(("editor", "vim")),
        ),
    ];
    let probe_items = [
        mem_fixture(
            "new-proj-stated",
            "project",
            Some("ws-1"),
            "active",
            "stated",
            "2026-11-20T10:00:00.000Z",
            Some(("pkg_mgr", "pnpm")),
        ),
        mem_fixture(
            "new-user-inferred",
            "user",
            None,
            "active",
            "inferred",
            "2026-11-20T10:00:00.000Z",
            Some(("editor", "vscode")),
        ),
        mem_fixture(
            "new-no-topic",
            "project",
            Some("ws-1"),
            "active",
            "stated",
            "2026-11-20T10:00:00.000Z",
            None,
        ),
    ];

    // Part 2: Watchdog assess_stall, assess_same_cause & stable_failure_class parity
    let ts_old_iso = "2026-11-19T00:00:00.000Z";
    let ts_recent_iso = "2026-11-19T00:05:00.000Z";
    let now_stalled_ms: i64 = 1_795_047_600_000; // 2026-11-19T00:20:00.000Z

    let rust_sessions = [
        WatchSessionFacts {
            session_id: "s-run-ok".into(),
            workspace_id: "ws-1".into(),
            plan_id: Some("p-1".into()),
            task_id: Some("t-1".into()),
            version: "v1".into(),
            status: "running".into(),
            completed_at: None,
            result_revision: None,
            started_at: Some(ts_old_iso.into()),
            last_progress_at: Some("2026-11-19T00:15:00.000Z".into()),
            progress_emitted_at: None,
            stall_id: None,
            leaves: vec![],
            needs_user: vec![],
            last_error: String::new(),
            interruption_reason: String::new(),
            interruption_code: String::new(),
            blocked_reason: String::new(),
            recoverable_interruption_count: 0,
            failure_log: vec![],
            verdict_outcome: None,
            verdict_evidence_refs: vec![],
        },
        WatchSessionFacts {
            session_id: "s-run-stalled".into(),
            workspace_id: "ws-1".into(),
            plan_id: Some("p-1".into()),
            task_id: Some("t-1".into()),
            version: "v1".into(),
            status: "running".into(),
            completed_at: None,
            result_revision: None,
            started_at: Some(ts_old_iso.into()),
            last_progress_at: Some(ts_recent_iso.into()),
            progress_emitted_at: None,
            stall_id: None,
            leaves: vec![],
            needs_user: vec![],
            last_error: String::new(),
            interruption_reason: String::new(),
            interruption_code: String::new(),
            blocked_reason: String::new(),
            recoverable_interruption_count: 0,
            failure_log: vec![],
            verdict_outcome: None,
            verdict_evidence_refs: vec![],
        },
        WatchSessionFacts {
            session_id: "s-wait-user".into(),
            workspace_id: "ws-1".into(),
            plan_id: Some("p-1".into()),
            task_id: Some("t-1".into()),
            version: "v1".into(),
            status: "running".into(),
            completed_at: None,
            result_revision: None,
            started_at: Some(ts_old_iso.into()),
            last_progress_at: Some(ts_old_iso.into()),
            progress_emitted_at: None,
            stall_id: None,
            leaves: vec![],
            needs_user: vec![("ap-1".into(), "approval".into())],
            last_error: String::new(),
            interruption_reason: String::new(),
            interruption_code: String::new(),
            blocked_reason: String::new(),
            recoverable_interruption_count: 0,
            failure_log: vec![],
            verdict_outcome: None,
            verdict_evidence_refs: vec![],
        },
        WatchSessionFacts {
            session_id: "s-result-ready".into(),
            workspace_id: "ws-1".into(),
            plan_id: Some("p-1".into()),
            task_id: Some("t-1".into()),
            version: "v1".into(),
            status: "result_ready".into(),
            completed_at: Some(ts_recent_iso.into()),
            result_revision: Some("rev-42".into()),
            started_at: Some(ts_old_iso.into()),
            last_progress_at: None,
            progress_emitted_at: None,
            stall_id: None,
            leaves: vec![],
            needs_user: vec![],
            last_error: String::new(),
            interruption_reason: String::new(),
            interruption_code: String::new(),
            blocked_reason: String::new(),
            recoverable_interruption_count: 0,
            failure_log: vec![],
            verdict_outcome: None,
            verdict_evidence_refs: vec![],
        },
    ];

    let same_cause_session_rust = WatchSessionFacts {
        session_id: "s-fail-3".into(),
        workspace_id: "ws-1".into(),
        plan_id: Some("p-9".into()),
        task_id: Some("t-9".into()),
        version: "v1".into(),
        status: "interrupted".into(),
        completed_at: None,
        result_revision: None,
        started_at: None,
        last_progress_at: None,
        progress_emitted_at: None,
        stall_id: None,
        leaves: vec![],
        needs_user: vec![],
        last_error: "upstream HTTP 503 service unavailable".into(),
        interruption_reason: "upstream HTTP 503 service unavailable".into(),
        interruption_code: String::new(),
        blocked_reason: String::new(),
        recoverable_interruption_count: 0,
        failure_log: vec![
            json!({ "taskId": "t-9", "cause": "gateway 503 overload" }),
            json!({ "taskId": "t-9", "cause": "http 503 again" }),
            json!({ "taskId": "t-9", "cause": "EACCES permission denied" }),
            json!({ "taskId": "other-task", "cause": "http 503" }),
        ],
        verdict_outcome: None,
        verdict_evidence_refs: vec![],
    };
    let failure_samples = [
        "request timed out after 30s",
        "连接超时",
        "ECONNRESET socket hang up",
        "EACCES permission denied",
        "HTTP 503 Bad Gateway",
        "model_tool_result_materialization_required",
    ];

    let expected = golden(include_str!("fixtures/legacy/memory.json"));
    // Compare memory conflict decisions
    let rust_conflicts: Vec<Value> = probe_items
        .iter()
        .map(|item| serde_json::to_value(memory_conflict_decision(item, &existing)).unwrap())
        .collect();
    assert_eq!(Value::Array(rust_conflicts), expected["conflicts"]);

    // Compare assess_stall outcomes
    let mut rust_stalls: Vec<StallAssessment> = rust_sessions
        .iter()
        .map(|s| assess_stall(s, now_stalled_ms, STALL_WINDOW_MS))
        .collect();
    // Item 387 (#691): a completed result no longer waits for verification.
    // Preserve the stall case for active verification with its progress clock.
    let mut verifying = rust_sessions[3].clone();
    verifying.status = "verifying".into();
    verifying.last_progress_at = verifying.completed_at.clone();
    rust_stalls.push(assess_stall(&verifying, now_stalled_ms, STALL_WINDOW_MS));
    assert_eq!(
        serde_json::to_value(&rust_stalls).unwrap(),
        expected["stalls"]
    );

    // Compare assess_same_cause outcome
    let rust_same_cause: SameCauseAssessment = assess_same_cause(&same_cause_session_rust, None);
    assert_eq!(
        serde_json::to_value(&rust_same_cause).unwrap(),
        expected["sameCause"]
    );
    assert!(rust_same_cause.stop_auto_retry);
    assert_eq!(rust_same_cause.count, 3);

    // Compare stable_failure_class across English + Chinese + machine codes
    let rust_classes: Vec<String> = failure_samples
        .iter()
        .map(|s| stable_failure_class(s))
        .collect();
    assert_eq!(
        serde_json::to_value(&rust_classes).unwrap(),
        expected["classes"]
    );
}
