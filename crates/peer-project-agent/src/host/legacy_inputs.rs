//! The v9 queue is imported under offline isolation. Reading a retained
//! message or a cursor must never schedule its execution.
use super::kxt_history::{self, AT, EXECUTED_INPUT, PENDING, TAIL_INPUT};
use super::*;
use crate::vnext::{actions, projection::Main};
use peer_store::matter::{
    MATTER_DATABASE, MatterStore,
    v10::{MatterKernelV10, cutover::OfflineIsolation},
};
use std::io::Write;

#[test]
fn kxt_backlog_retains_original_inputs_and_requires_explicit_authorized_reentry() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let workspace = tempfile::tempdir().unwrap();
    let entry = crate::NativeProjectHost::new(root, "test", None)
        .unwrap()
        .registry()
        .register(&workspace.path().to_string_lossy(), None)
        .unwrap();
    let w = &entry.workspace_id;
    let id = kxt_history::CONVERSATION;
    let (profile, _) = crate::BotProfileStore::new(root)
        .create(&crate::CreateBotProfile {
            workspace_id: w,
            display_name: "KXT",
            managed: false,
            agent_conversation_id: id,
            avatar_salt: "",
        })
        .unwrap();
    let bot = profile.registration_id.unwrap();
    kxt_history::seed_conversation(
        root,
        id,
        json!({"workspaceId":w,"mode":"project_agent","role":"project_agent"}),
    );
    kxt_history::seed_input_queue(root, w);
    let file = root.join("conversations").join(format!("{id}.jsonl"));
    let mut out = fs::OpenOptions::new().append(true).open(&file).unwrap();
    for (input, kind) in [(EXECUTED_INPUT, "agent_reply"), (TAIL_INPUT, "agent_turn")] {
        writeln!(out,"{}",json!({"id":format!("receipt-{input}"),"kind":kind,"role":"assistant","replyTo":[format!("input-{input}")],
            "content":"delivered","meta":{"diagnosticTiming":{"outcome":"stopped"}},"createdAt":AT})).unwrap();
    }
    drop(out);
    let original = fs::read(&file).unwrap();
    MatterStore::new(root).create_legacy_fixture().unwrap();
    let offline = OfflineIsolation::acquire(root, true, true, true).unwrap();
    crate::vnext::offline::migrate(&offline).unwrap();
    drop(offline);
    let host = NativeProjectHost::new(root, "test", None).unwrap();
    host.ensure_lease(w).unwrap();
    let mut k = MatterKernelV10::open_live(root).unwrap();
    let l = k.logical_for_bot(w, &bot).unwrap().unwrap();
    let db = rusqlite::Connection::open(root.join(MATTER_DATABASE)).unwrap();
    let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(
        count("SELECT count(*) FROM turn_attempts WHERE state='answered'"),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM turn_attempts WHERE state='cancelled'"),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM turn_attempts WHERE state='failed' AND retryable=1"),
        6
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM legacy_map WHERE kind='Queue' AND proof_json LIKE '%Fixture input%'"
        ),
        0
    );
    let parent:String=db.query_row("SELECT attempt_id FROM turn_attempts WHERE input_id=? AND input_ref LIKE 'archive:queue:%'",[PENDING[0]],|r|r.get(0)).unwrap();
    let main = Main {
        workspace: w,
        bot: &bot,
        logical: &l,
    };
    let cmd = actions::Command {
        workspace_id: w.clone(),
        bot_id: bot.clone(),
        logical_conversation_id: l.clone(),
        action_id: format!("retry_attempt-{parent}"),
        operation_id: "retry-old".into(),
        expected_version: 1,
        answers: None,
        attempt_id: None,
        confirmed: None,
        retry_input: None,
    };
    let receipt = actions::execute(&host, &mut k, main, "retry_attempt", &cmd).unwrap();
    assert_eq!(receipt["receipt"]["causeCode"], "BINDING_INVALID");
    assert_eq!(
        receipt,
        actions::execute(&host, &mut k, main, "retry_attempt", &cmd).unwrap()
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM turn_attempts WHERE state='failed' AND retryable=0 AND failure_cause_code='BINDING_INVALID'"
        ),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM control_operations WHERE principal='legacy-input-retry'"),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM timeline_outbox WHERE purpose='failure'"),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM turn_attempts WHERE state IN ('queued','preparing','running')"),
        0
    );
    assert_eq!(fs::read(file).unwrap(), original);
    let fence = actions::acquire_fence(&host, &mut k, main, None).unwrap();
    while k.commit_next_timeline_item(fence, &l).unwrap().is_some() {}
    let first = host.directory().read_interactions(w, 2, None).unwrap();
    assert!(
        first
            .messages
            .iter()
            .any(|m| m["card"] == "agent_unavailable")
    );
    let next = host
        .directory()
        .read_interactions(w, 2, Some(first.next_cursor.as_deref().unwrap()))
        .unwrap();
    assert_eq!(first.source_version, next.source_version);
    assert_ne!(first.messages[0]["id"], next.messages[0]["id"]);
}
