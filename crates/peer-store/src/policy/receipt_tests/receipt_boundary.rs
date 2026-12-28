use crate::{
    ApprovalDecision, ApprovalState, ApprovalStore, HostApproval, PolicyStore, ProjectTurnApproval,
    StoreError, vault_rules::RuleError,
};
use peer_protocol::LocalAccessLevel::{AskBeforeLocal, RestrictedLocal};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

const AT: &str = "2026-12-01T12:00:00Z";

fn request(id: &str) -> Value {
    json!({"workspaceId":"w","approvalId":id,"operationId":id,"decision":if id=="denied"{"deny"}else{"allow_once"},"expectedPolicyRevision":1})
}

fn profile(home: &Path, owner: &str) {
    fs::write(home.join("projects/w/profile.json"),json!({"workspaceId":"w","agentConversationId":owner,"displayName":"Test","status":"active","avatar":{}}).to_string()).unwrap();
}

fn vault(home: &Path) -> Connection {
    Connection::open_with_flags(
        home.join("project-runtime/vault.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
}

fn raw(db: &Connection) -> Vec<(String, String, String)> {
    let counts:(i64,i64,i64,i64)=db.query_row("SELECT (SELECT count(*) FROM vault_approval_intents),(SELECT count(*) FROM vault_rule_operations),(SELECT count(*) FROM vault_rules),(SELECT count(*) FROM vault_rule_events)",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    assert_eq!(counts, (0, 4, 0, 0));
    db.prepare(
        "SELECT operation_id,fingerprint,receipt FROM vault_rule_operations ORDER BY operation_id",
    )
    .unwrap()
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

fn settle(home: &Path, store: &PolicyStore) {
    let logs = ApprovalStore::new(home);
    for id in ["approved", "denied", "failed", "legacy"] {
        let row = logs
            .open_project_turn(
                &HostApproval {
                    approval_id: id,
                    workspace_id: Some("w"),
                    conversation_id: "bot",
                    stream_id: id,
                    plan_id: None,
                    session_id: None,
                    capability_id: "local.file.read",
                    args_digest: &"a".repeat(64),
                    policy_revision: "bot:w:bot:1",
                    created_at: AT,
                    deadline_at: Some("2030-01-01T00:00:00Z"),
                },
                ProjectTurnApproval {
                    tool_call_id: id,
                    operation_digest: &"b".repeat(64),
                    scope: &json!({"file":"synthetic"}),
                    suggested_rule_scope: None,
                    review: Some("synthetic"),
                    runtime_worker: None,
                },
            )
            .unwrap();
        let q = request(id);
        store.prepare_vault_choice(id, &q, &row, 1).unwrap();
        assert!(store.vault_approval_pending(id, &q).unwrap());
        let answer = if matches!(id, "approved" | "denied") {
            let decision = logs
                .decide(
                    &row,
                    if id == "approved" {
                        ApprovalState::Approved
                    } else {
                        ApprovalState::Denied
                    },
                    ApprovalDecision::LocalUser,
                    AT,
                    (id == "denied").then_some("local_user_denied"),
                    None,
                )
                .unwrap();
            assert!(decision["conversationId"] == "bot");
            json!({"ok":true,"approval":decision})
        } else {
            json!({"ok":false,"code":"APPROVAL_NOT_LIVE"})
        };
        if id == "failed" {
            let cold = home.to_owned();
            super::BEFORE_VAULT_COMMIT.set(Some(Box::new(move||{
                    let db=vault(&cold);
                    let pending:(i64,i64)=db.query_row("SELECT (SELECT count(*) FROM vault_approval_intents WHERE operation_id='failed'), (SELECT count(*) FROM vault_rule_operations WHERE operation_id='failed')",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
                    assert_eq!(pending,(1,0));
                })));
        }
        let saved = store.remember_approval_result(id, &q, &answer).unwrap();
        assert!(saved == answer);
        assert!(super::BEFORE_VAULT_COMMIT.take().is_none());
        assert!(store.vault_approval_receipt(id, &q).unwrap().as_ref() == Some(&saved));
    }
    // Historical two-field fixture only. No association is inferable
    // from the still present approval log for this ID.
    let db = Connection::open_with_flags(
        home.join("project-runtime/vault.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    assert_eq!(
        db.execute(
            "UPDATE vault_rule_operations SET receipt=? WHERE operation_id='legacy'",
            [json!({"ok":false,"code":"APPROVAL_NOT_LIVE"}).to_string()]
        )
        .unwrap(),
        1
    );
    drop(db);
    fs::write(
        home.join("original.json"),
        serde_json::to_vec(&raw(&vault(home))).unwrap(),
    )
    .unwrap();
}

use crate::vault_rules::ApprovalReplay;

fn check(home: &Path, case: &str, store: &PolicyStore) {
    let current = store.read_existing("w");
    match case {
        "successor" => {
            let p = current.unwrap();
            assert_eq!((p.conversation_id.as_str(), p.revision), ("successor", 1));
        }
        "original" => {
            let p = current.unwrap();
            assert_eq!(
                (p.conversation_id.as_str(), p.revision, p.access_level),
                ("bot", 2, RestrictedLocal)
            );
        }
        "retired" => assert_eq!(current, Err(StoreError::NotFound)),
        "revoked" => assert_eq!(current, Err(StoreError::OutOfScope)),
        _ => unreachable!(),
    }
    let original: Vec<(String, String, String)> =
        serde_json::from_slice(&fs::read(home.join("original.json")).unwrap()).unwrap();
    assert!(raw(&vault(home)) == original);
    for (id, _, raw_result) in &original {
        let mut public: Value = serde_json::from_str(raw_result).unwrap();
        let owner = public.as_object_mut().unwrap().remove("_approvalOwner");
        if id == "failed" {
            assert_eq!(
                owner,
                Some(json!({"workspaceId":"w","parentConversationId":"bot"}))
            );
        } else {
            assert!(owner.is_none());
        }
        if matches!(id.as_str(), "failed" | "legacy") {
            assert_eq!(public, json!({"ok":false,"code":"APPROVAL_NOT_LIVE"}));
        }
        let q = request(id);
        let r = store.approval_replay(id, &q);
        let receipt = store.vault_approval_receipt(id, &q);
        let pending = store.vault_approval_pending(id, &q);
        if case == "original" && id != "legacy" {
            assert!(matches!(r,Ok(ApprovalReplay::Completed(v)) if v==public));
            assert!(matches!(receipt,Ok(Some(v)) if v==public));
            assert_eq!(pending, Ok(false));
            let mut changed = q.clone();
            changed["expectedPolicyRevision"] = json!(2);
            assert!(matches!(
                store.approval_replay(id, &changed),
                Err(RuleError::OperationConflict)
            ));
        } else {
            let denied = |e| match case {
                "retired" => matches!(e, RuleError::Store(StoreError::NotFound)),
                _ => matches!(e, RuleError::Store(StoreError::OutOfScope)),
            };
            assert!(r.err().is_some_and(denied), "{case} {id} replay");
            assert!(receipt.err().is_some_and(denied), "{case} {id} receipt");
            assert!(pending.err().is_some_and(denied), "{case} {id} pending");
        }
    }
    assert!(raw(&vault(home)) == original);
    eprintln!(
        "pid={} {case} verified approved denied failed legacy and exact ledger",
        std::process::id()
    );
}

#[test]
fn warm_and_fresh_process_after_commit() {
    const ROOT: &str = "WRITER_RECEIPT_SYNTHETIC";
    const CASES: [&str; 4] = ["original", "successor", "revoked", "retired"];
    if let Some(dir) = std::env::var_os(ROOT) {
        for case in CASES {
            let home = PathBuf::from(&dir).join(case);
            check(&home, case, &PolicyStore::new(&home));
        }
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut observers = Vec::new();
    for case in CASES {
        let home = dir.path().join(case);
        fs::create_dir_all(home.join("projects/w")).unwrap();
        profile(&home, "bot");
        let store = PolicyStore::new(&home);
        store.initialize(AskBeforeLocal, AT, None).unwrap();
        assert_eq!(store.read_existing("w").unwrap().revision, 1);
        settle(&home, &store);
        let db = vault(&home);
        let version = db
            .query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap();
        observers.push((db, version));
        match case {
            "successor" | "revoked" => {
                if case == "successor" {
                    profile(&home, "successor");
                }
                let db = Connection::open_with_flags(
                    home.join("project-runtime/bot-access.sqlite"),
                    OpenFlags::SQLITE_OPEN_READ_WRITE,
                )
                .unwrap();
                assert_eq!(db.execute("UPDATE access_policy SET conversationId='successor' WHERE workspaceId='w' AND conversationId='bot' AND revision=1",[]).unwrap(),1);
                assert!(db.is_autocommit());
            }
            "original" => {
                store
                    .update_existing("w", 1, RestrictedLocal, "2026-12-01T12:00:01Z")
                    .unwrap();
            }
            "retired" => {
                let path = home.join("projects/w/profile.json");
                let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                doc["status"] = json!("archived");
                fs::write(path, doc.to_string()).unwrap();
            }
            _ => unreachable!(),
        }
        check(&home, case, &store);
        check(&home, case, &PolicyStore::new(&home));
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "policy::receipt_tests::receipt_boundary::warm_and_fresh_process_after_commit",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(ROOT, dir.path())
        .output()
        .unwrap();
    eprint!("{}", String::from_utf8_lossy(&child.stderr));
    assert!(child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"));
    for (db, version) in observers {
        assert_eq!(
            db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            version
        );
    }
}

#[test]
fn changed_subject_between_read_and_return_blocks_warm_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    fs::create_dir_all(home.join("projects/w")).unwrap();
    profile(home, "bot");
    let store = PolicyStore::new(home);
    store.initialize(AskBeforeLocal, AT, None).unwrap();
    settle(home, &store);
    let before = raw(&vault(home));
    let root = home.to_owned();
    let hook = crate::policy::vault_store::install_h2_before_t3_hook(move |attempt| {
        assert_eq!(attempt, 0);
        profile(&root, "successor");
    });
    assert!(matches!(
        store.vault_approval_receipt("failed", &request("failed")),
        Err(RuleError::Store(StoreError::VersionChanged))
    ));
    drop(hook);
    assert_eq!(store.read_existing("w"), Err(StoreError::OutOfScope));
    assert!(raw(&vault(home)) == before);
}
