use super::*;
use LocalAccessLevel::{AskBeforeLocal as Ask, RestrictedLocal as Restricted};
use std::{cell::Cell, fs, sync::mpsc};

thread_local! {
    pub(super) static AFTER_VAULT_BEGIN: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
    pub(super) static BEFORE_VAULT_COMMIT: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
    pub(super) static AFTER_COMMIT: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
    pub(super) static FAIL_CLOSE: Cell<bool> = const { Cell::new(false) };
    pub(super) static FAIL_VAULT_CLOSE: Cell<bool> = const { Cell::new(false) };
    pub(super) static ABORT_COMMIT: Cell<bool> = const { Cell::new(false) };
}

fn profile(home: &Path, conversation: &str) {
    let dir = home.join("projects/ws");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("profile.json"),
        serde_json::json!({
            "workspaceId":"ws","displayName":"Test","agentConversationId":conversation,"avatar":{}
        })
        .to_string(),
    )
    .unwrap();
}

fn rows(home: &Path) -> Vec<BotAccessPolicy> {
    let conn = Connection::open_with_flags(
        home.join("project-runtime/bot-access.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut q=conn.prepare("SELECT workspaceId,conversationId,revision,accessLevel,updatedAt,source FROM access_policy ORDER BY revision").unwrap();
    q.query_map([], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
        ))
    })
    .unwrap()
    .map(|row| decode_policy_row("ws", row.unwrap()).unwrap())
    .collect()
}

#[test]
fn later_writer_can_reply_first_but_never_sign_an_earlier_receipt() {
    for case in ["update", "register", "existing", "unchanged"] {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let a = PolicyStore::new(home);
        a.initialize(Ask, "initial", None).unwrap();
        profile(home, "conv");
        if case != "register" {
            a.read_or_register("ws", "seed").unwrap();
        }
        let watch = crate::subscribe_auth_epoch(home, "ws");
        let (reached, hold) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let (first, second) = std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                AFTER_COMMIT.set(Some(Box::new(move || {
                    reached.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                })));
                match case {
                    "register" | "existing" => a.read_or_register("ws", "register").unwrap(),
                    "unchanged" => a.update_existing("ws", 1, Ask, "unchanged").unwrap(),
                    _ => a.update_existing("ws", 1, Restricted, "a").unwrap(),
                }
            });
            hold.recv_timeout(Duration::from_secs(5)).unwrap();
            let expected = if case == "update" { 2 } else { 1 };
            let before = rows(home);
            let b = PolicyStore::new(home).update_existing(
                "ws",
                expected,
                if expected == 2 { Ask } else { Restricted },
                "b",
            );
            release.send(()).unwrap();
            let first = worker.join().unwrap();
            assert_eq!(before.last(), Some(&first));
            (first, b.unwrap())
        });
        let all = rows(home);
        assert_eq!(all.len(), second.revision as usize);
        assert_eq!(all.last(), Some(&second));
        assert_eq!(second.revision, first.revision + 1);
        assert_eq!(PolicyStore::new(home).read_existing("ws").unwrap(), second);
        assert_eq!(watch.borrow().revision, second.revision - 1);
        eprintln!("{case} A={first:?} B={second:?} epoch={:?}", watch.borrow());
    }
}

#[test]
fn post_commit_checkpoint_failure_never_reclassifies_a_success() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let store = PolicyStore::new(home);
    let watch = crate::subscribe_auth_epoch(home, "ws");
    FAIL_CLOSE.set(true);
    assert!(
        store
            .initialize(Ask, "initial", None)
            .unwrap()
            .created_authority
    );
    assert!(!FAIL_CLOSE.get());
    profile(home, "conv");
    for when in ["first", "existing"] {
        FAIL_CLOSE.set(true);
        let receipt = store.read_or_register("ws", when).unwrap();
        assert_eq!(receipt.updated_at, "first");
        assert_eq!(receipt.source, "new_bot");
        assert!(!FAIL_CLOSE.get());
        assert_eq!(rows(home), vec![receipt]);
    }
    assert_eq!(watch.borrow().revision, 0);
    FAIL_CLOSE.set(true);
    let receipt = store
        .update_existing("ws", 1, Restricted, "downgrade")
        .unwrap();
    assert!(!FAIL_CLOSE.get());
    assert_eq!(watch.borrow().revision, 1);
    assert_eq!(store.read_existing("ws").unwrap(), receipt);
    assert_eq!(rows(home).len(), 2);
}

#[test]
fn commit_veto_rolls_back_and_subject_replacement_blocks_disclosure_after_commit() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let store = PolicyStore::new(home);
    store.initialize(Ask, "initial", None).unwrap();
    profile(home, "conv");
    let watch = crate::subscribe_auth_epoch(home, "ws");
    ABORT_COMMIT.set(true);
    assert!(store.read_or_register("ws", "veto").is_err());
    assert!(rows(home).is_empty());
    let before = store.read_or_register("ws", "registered").unwrap();
    ABORT_COMMIT.set(true);
    assert!(store.update_existing("ws", 1, Restricted, "veto").is_err());
    assert_eq!(rows(home), vec![before]);
    assert_eq!(watch.borrow().revision, 0);
    let dir = home.to_owned();
    AFTER_COMMIT.set(Some(Box::new(move || profile(&dir, "different"))));
    assert!(matches!(
        store.update_existing("ws", 1, Restricted, "committed"),
        Err(PolicyUpdateError::Store(StoreError::VersionChanged))
    ));
    assert_eq!(watch.borrow().revision, 1);
    let all = rows(home);
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].conversation_id, "conv");
    assert_eq!(all[1].access_level, Restricted);
    assert_eq!(store.read_existing("ws"), Err(StoreError::OutOfScope));
    assert_eq!(
        store.read_or_register("ws", "again"),
        Err(StoreError::OutOfScope)
    );
    assert_eq!(rows(home), all);
}

#[test]
fn append_requires_one_decodable_matching_row_before_commit() {
    // Directly exercise the append invariant. Live admission separately rejects triggers.
    for action in [
        "BEFORE INSERT ON access_policy BEGIN SELECT RAISE(IGNORE); END",
        "AFTER INSERT ON access_policy BEGIN UPDATE access_policy SET source='new_bot'; END",
        "AFTER INSERT ON access_policy BEGIN UPDATE access_policy SET updatedAt=x'FF'; END",
    ] {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE access_policy(workspaceId,conversationId,revision,accessLevel,updatedAt,source)").unwrap();
        db.execute_batch(&format!("CREATE TRIGGER inject {action}"))
            .unwrap();
        let tx = db.transaction().unwrap();
        assert_eq!(
            append_policy(
                &tx,
                BotAccessPolicy {
                    workspace_id: "ws".into(),
                    conversation_id: "conv".into(),
                    revision: 2,
                    access_level: Restricted,
                    updated_at: "a".into(),
                    source: "local_ui".into()
                }
            ),
            Err(StoreError::PolicyUnavailable)
        );
        drop(tx);
        assert_eq!(current_optional(&db, "ws").unwrap(), None);
    }
}

#[test]
fn stage2_vault_pre_decision_vs_post_commit_receipt_and_close_fault() {
    use crate::vault_rules::{ApprovalIntent, ApprovalReplay, RuleError};
    use crate::{
        ApprovalDecision, ApprovalState, ApprovalStore, HostApproval, ProjectTurnApproval,
    };
    use peer_protocol::vault::{
        VaultBotScope, VaultRuleDecision, VaultRuleDraft, VaultScopeConstraint,
    };
    use serde_json::json;

    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    let ws_dir = tempfile::tempdir().unwrap();
    let ws_file = fs::canonicalize(ws_dir.path()).unwrap().join("doc.txt");
    fs::write(&ws_file, "data").unwrap();
    let store = PolicyStore::new(home);
    let at = "2026-12-26T00:00:00Z";
    store.initialize(Ask, at, None).unwrap();
    profile(home, "conv");
    let policy = store.read_or_register("ws", at).unwrap();
    let stamp = format!("bot:ws:{}:{}", policy.conversation_id, policy.revision);
    let approvals = ApprovalStore::new(home);
    let scope = VaultScopeConstraint::ExactPath {
        path: ws_file.to_string_lossy().into_owned(),
    };
    let open_row = |id: &str| {
        approvals
            .open_project_turn(
                &HostApproval {
                    approval_id: id,
                    workspace_id: Some("ws"),
                    conversation_id: "conv",
                    stream_id: "turn",
                    plan_id: None,
                    session_id: None,
                    capability_id: "local.file.read",
                    args_digest: &"a".repeat(64),
                    policy_revision: &stamp,
                    created_at: at,
                    deadline_at: Some("2099-01-01T00:00:00Z"),
                },
                ProjectTurnApproval {
                    tool_call_id: "call",
                    operation_digest: &"c".repeat(64),
                    scope: &json!({"file":"doc.txt"}),
                    suggested_rule_scope: Some(&scope),
                    review: Some("fixture"),
                    runtime_worker: None,
                },
            )
            .unwrap()
    };
    let vault_counts = || -> (i64, i64, i64, i64) {
        let path = home.join("project-runtime/vault.sqlite");
        if !path.exists() {
            return (0, 0, 0, 0);
        }
        let db =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let c = |t: &str| -> i64 {
            db.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                .unwrap_or(0)
        };
        (
            c("vault_approval_intents"),
            c("vault_rule_operations"),
            c("vault_rules"),
            c("vault_rule_events"),
        )
    };

    let row_choice = open_row("ap-choice");
    let req_choice = json!({
        "operationId": "op-choice",
        "approvalId": "ap-choice",
        "workspaceId": "ws",
        "decision": "allow_once",
        "expectedPolicyRevision": stamp,
    });
    let row_always = open_row("ap-always");
    let req_always = json!({
        "operationId": "op-always",
        "approvalId": "ap-always",
        "workspaceId": "ws",
        "decision": "allow_always",
        "expectedPolicyRevision": stamp,
    });

    // Phase 1: Pre-commit unentered under 4-slot policy reader pool saturation ->
    // safe refusal LockBusy, zero writes (no bypass direct connection).
    let policy_db_path = home.join("project-runtime/bot-access.sqlite");
    {
        let _loans = super::reader::hold_all_slots(&policy_db_path);
        assert_eq!(
            store.prepare_vault_choice("op-choice", &req_choice, &row_choice, policy.revision),
            Err(RuleError::Store(StoreError::LockBusy))
        );
        assert_eq!(
            store.prepare_vault_approval(
                ApprovalIntent {
                    operation_id: "op-always".into(),
                    approval_id: "ap-always".into(),
                    workspace: "ws".into(),
                    policy_revision: policy.revision,
                    observed: scope.clone(),
                    override_scope: None,
                },
                &row_always,
                &req_always,
                ws_dir.path(),
                at,
            ),
            Err(RuleError::Store(StoreError::LockBusy))
        );
        assert_eq!(vault_counts(), (0, 0, 0, 0));
    }

    // Same revision, different principal: even a real open approval must not
    // be prepared under a successor's policy. Restore only the test fixture.
    let rebind = |conv: &str| {
        profile(home, conv);
        let db = Connection::open(&policy_db_path).unwrap();
        assert_eq!(
            db.execute(
                "UPDATE access_policy SET conversationId=?1 WHERE workspaceId='ws'",
                [conv]
            )
            .unwrap(),
            1
        );
        assert_eq!(store.read_existing("ws").unwrap().revision, 1);
    };
    rebind("other");
    assert_eq!(
        store.prepare_vault_choice("op-choice", &req_choice, &row_choice, 1),
        Err(RuleError::ApprovalUnavailable)
    );
    assert_eq!(
        store.prepare_vault_approval(
            ApprovalIntent {
                operation_id: "op-always".into(),
                approval_id: "ap-always".into(),
                workspace: "ws".into(),
                policy_revision: 1,
                observed: scope.clone(),
                override_scope: None,
            },
            &row_always,
            &req_always,
            ws_dir.path(),
            at
        ),
        Err(RuleError::ApprovalUnavailable)
    );
    assert!(!home.join("project-runtime/vault.sqlite").exists());
    rebind("conv");
    // Prepare both intents cleanly while reader pool is free.
    store
        .prepare_vault_choice("op-choice", &req_choice, &row_choice, policy.revision)
        .unwrap();
    store
        .prepare_vault_approval(
            ApprovalIntent {
                operation_id: "op-always".into(),
                approval_id: "ap-always".into(),
                workspace: "ws".into(),
                policy_revision: policy.revision,
                observed: scope.clone(),
                override_scope: None,
            },
            &row_always,
            &req_always,
            ws_dir.path(),
            at,
        )
        .unwrap();
    assert_eq!(vault_counts(), (2, 0, 0, 0));

    let decided_always = approvals
        .decide(
            &row_always,
            ApprovalState::Approved,
            ApprovalDecision::LocalUser,
            at,
            Some("local_user_allowed_always"),
            None,
        )
        .unwrap();

    // Phase 2: A saturated pool must reject activation before the write.
    AFTER_VAULT_BEGIN.set(Some(Box::new(|| panic!("entered writer while saturated"))));
    {
        let _loans = super::reader::hold_all_slots(&policy_db_path);
        assert_eq!(
            store.activate_vault_approval(&row_always, &decided_always, &scope, at),
            Err(RuleError::Store(StoreError::LockBusy))
        );
        assert_eq!(vault_counts(), (2, 0, 0, 0));
    }

    assert!(AFTER_VAULT_BEGIN.take().is_some());
    // Hold the three remaining slots throughout a real IMMEDIATE transaction.
    // A nested acquire would block this very thread until its own deadline.
    let held = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let loans = held.clone();
    let h = home.to_owned();
    AFTER_VAULT_BEGIN.set(Some(Box::new(move || {
        let other = Connection::open_with_flags(
            h.join("project-runtime/vault.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();
        other.busy_timeout(Duration::ZERO).unwrap();
        let error = other.execute_batch("BEGIN IMMEDIATE").unwrap_err();
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy)
        );
        let until = std::time::Instant::now() + Duration::from_secs(1);
        for _ in 0..3 {
            loans
                .borrow_mut()
                .push(super::reader::reserve(&h, until).unwrap());
        }
        assert_eq!(super::reader::occupied_for_test(&h), 4);
    })));
    // Activate cleanly, and remember choice result.
    let activated = store
        .activate_vault_approval(&row_always, &decided_always, &scope, at)
        .unwrap();
    assert_eq!(activated.decision, VaultRuleDecision::AllowAlways);
    assert_eq!(held.borrow().len(), 3);
    assert_eq!(super::reader::occupied_for_test(home), 3);
    drop(held);
    assert_eq!(super::reader::occupied_for_test(home), 0);
    let decided_choice = approvals
        .decide(
            &row_choice,
            ApprovalState::Approved,
            ApprovalDecision::LocalUser,
            at,
            None,
            None,
        )
        .unwrap();
    let choice_reply = json!({"ok": true, "approval": decided_choice});
    assert_eq!(
        store
            .remember_approval_result("op-choice", &req_choice, &choice_reply)
            .unwrap(),
        choice_reply
    );
    assert_eq!(vault_counts(), (0, 2, 1, 1));

    // Phase 3: Post-commit receipt delivery & original-key read-only checks under 4-slot saturation ->
    // MUST succeed without borrowing a policy reader slot and without mutating Vault tables.
    {
        let _loans = super::reader::hold_all_slots(&policy_db_path);
        assert_eq!(super::reader::occupied_for_test(home), 4);
        {
            let _checking = super::reader::reserve_receipt(home).unwrap();
            assert!(matches!(
                store.approval_replay("op-choice", &req_choice),
                Err(RuleError::Store(StoreError::LockBusy))
            ));
        }
        assert!(matches!(
            store.approval_replay("op-choice", &req_choice).unwrap(),
            ApprovalReplay::Completed(v) if v == choice_reply
        ));
        assert!(
            store
                .vault_approval_receipt("op-always", &req_always)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            store
                .vault_approval_pending("op-always", &req_always)
                .unwrap(),
            false
        );
        assert_eq!(vault_counts(), (0, 2, 1, 1));
    }

    // Cold original-key replay must not re-enter activation or checkpoint writes.
    let reopened = PolicyStore::new(home);
    AFTER_VAULT_BEGIN.set(Some(Box::new(|| panic!("rewrote a committed operation"))));
    assert_eq!(
        reopened
            .remember_approval_result("op-choice", &req_choice, &choice_reply)
            .unwrap(),
        choice_reply
    );
    assert_eq!(
        reopened.activate_vault_approval(&row_always, &decided_always, &scope, at),
        Err(RuleError::ApprovalUnavailable)
    );
    assert!(AFTER_VAULT_BEGIN.take().is_some());
    assert_eq!(vault_counts(), (0, 2, 1, 1));

    // Phase 4: Post-commit Vault config close fault keeps independent Vault error channel intact
    // while committed rows remain visible on independent read-only cold read.
    let make_upsert = || peer_protocol::vault::UpsertVaultRule {
        operation_id: "op-close-fault".into(),
        expected_revision: None,
        rule: VaultRuleDraft {
            id: None,
            bot_scope: VaultBotScope::Global,
            capability: "local.file.read".into(),
            scope_constraint: scope.clone(),
            decision: VaultRuleDecision::Deny,
        },
    };
    FAIL_VAULT_CLOSE.set(true);
    let close_err = store.upsert_vault_rule(make_upsert(), Some(ws_dir.path()), at);
    assert_eq!(
        close_err,
        Err(RuleError::Store(StoreError::PolicyUnavailable)),
        "Vault finish_write must keep independent error channel intact"
    );
    assert!(!FAIL_VAULT_CLOSE.get());
    assert_eq!(vault_counts(), (0, 3, 2, 2));
    // Replaying exact same key returns committed rule with broadcast=false and zero extra rows.
    let (replayed, broadcast) = store
        .upsert_vault_rule(make_upsert(), Some(ws_dir.path()), at)
        .unwrap();
    assert!(!broadcast);
    assert_eq!(replayed.decision, VaultRuleDecision::Deny);
    assert_eq!(vault_counts(), (0, 3, 2, 2));

    // Phase 5: external_directory distinguishes genuine inapplicable vs transient observation failure.
    // Under AskBeforeLocal on /tmp -> genuinely inapplicable Ok(None).
    assert_eq!(
        crate::vault_rules::external_directory(home, "ws", ws_dir.path(), ws_dir.path()),
        Ok(None)
    );
    // Under 4-slot policy reader saturation -> Err(StoreError::LockBusy), never Ok(None).
    {
        let _loans = super::reader::hold_all_slots(&policy_db_path);
        assert_eq!(
            crate::vault_rules::external_directory(home, "ws", ws_dir.path(), ws_dir.path()),
            Err(StoreError::LockBusy)
        );
    }
    // Under FullLocal -> genuinely inapplicable Ok(None).
    store
        .update_existing("ws", policy.revision, LocalAccessLevel::FullLocal, at)
        .unwrap();
    assert_eq!(
        crate::vault_rules::external_directory(home, "ws", ws_dir.path(), ws_dir.path()),
        Ok(None)
    );
}

mod receipt_boundary;
