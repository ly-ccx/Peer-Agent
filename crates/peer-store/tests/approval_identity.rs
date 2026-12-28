#![forbid(unsafe_code)]
use peer_protocol::{LocalAccessLevel, vault::VaultScopeConstraint};
use peer_store::{
    ApprovalDecision, ApprovalState, ApprovalStore, HostApproval, PolicyStore, ProjectTurnApproval,
    vault_rules::{ApprovalIntent, RuleError},
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{fs, path::Path};
const AT: &str = "2026-12-01T12:00:00Z";

struct Fixture {
    home: tempfile::TempDir,
    policy: PolicyStore,
    logs: ApprovalStore,
    scope: VaultScopeConstraint,
    row: Value,
    request: Value,
}

impl Fixture {
    fn new(decision: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("projects/w")).unwrap();
        fs::write(root.join("note.txt"), "demo").unwrap();
        fs::write(root.join("projects/w/profile.json"),json!({"workspaceId":"w","agentConversationId":"bot","status":"active","displayName":"Fixture","avatar":{"kind":"generated"}}).to_string()).unwrap();
        let policy = PolicyStore::new(&root);
        policy
            .initialize(LocalAccessLevel::AskBeforeLocal, AT, None)
            .unwrap();
        let logs = ApprovalStore::new(&root);
        let scope = VaultScopeConstraint::ExactPath {
            path: root.join("note.txt").to_str().unwrap().into(),
        };
        let row = logs
            .open_project_turn(
                &HostApproval {
                    approval_id: "approval",
                    workspace_id: Some("w"),
                    conversation_id: "bot",
                    stream_id: "turn",
                    plan_id: None,
                    session_id: None,
                    capability_id: "local.file.read",
                    args_digest: &"a".repeat(64),
                    policy_revision: "bot:w:bot:1",
                    created_at: AT,
                    deadline_at: Some("2030-01-01T00:00:00Z"),
                },
                ProjectTurnApproval {
                    tool_call_id: "call",
                    operation_digest: &"b".repeat(64),
                    scope: &json!({"file":"note.txt"}),
                    suggested_rule_scope: Some(&scope),
                    review: Some("synthetic"),
                    runtime_worker: None,
                },
            )
            .unwrap();
        let request = json!({"workspaceId":"w","approvalId":"approval","operationId":"op","decision":decision,"expectedPolicyRevision":1,"extra":{"a":1,"b":[{"x":1,"y":2},3]}});
        Self {
            home,
            policy,
            logs,
            scope,
            row,
            request,
        }
    }
    fn db(&self) -> Connection {
        Connection::open(self.home.path().join("project-runtime/vault.sqlite")).unwrap()
    }
    fn prepare(&self, q: &Value) -> Result<(), RuleError> {
        if self.request["decision"] == "allow_always" {
            self.policy.prepare_vault_approval(
                ApprovalIntent {
                    operation_id: "op".into(),
                    approval_id: "approval".into(),
                    workspace: "w".into(),
                    policy_revision: 1,
                    observed: self.scope.clone(),
                    override_scope: None,
                },
                &self.row,
                q,
                Path::new(&self.home.path().canonicalize().unwrap()),
                AT,
            )
        } else {
            self.policy.prepare_vault_choice("op", q, &self.row, 1)
        }
    }
    fn counts(&self) -> (i64, i64, i64, i64) {
        self.db().query_row("SELECT (SELECT count(*) FROM vault_approval_intents),(SELECT count(*) FROM vault_rule_operations),(SELECT count(*) FROM vault_rules),(SELECT count(*) FROM vault_rule_events)",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap()
    }
    fn reordered(&self) -> Value {
        let mut q = self.request.clone();
        q.as_object_mut().unwrap().sort_keys();
        q["extra"] = json!({"b":[{"y":2,"x":1},3],"a":1});
        q
    }
    fn decide(&self) -> Value {
        let (state, reason) = match self.request["decision"].as_str().unwrap() {
            "allow_always" => (ApprovalState::Approved, Some("local_user_allowed_always")),
            "allow_once" => (ApprovalState::Approved, None),
            _ => (ApprovalState::Denied, Some("local_user_denied")),
        };
        self.logs
            .decide(
                &self.row,
                state,
                ApprovalDecision::LocalUser,
                AT,
                reason,
                None,
            )
            .unwrap()
    }
}

#[test]
fn semantic_choices_replay_bound_results_only() {
    use peer_store::StoreError;

    for decision in ["allow_once", "deny"] {
        let f = Fixture::new(decision);
        f.prepare(&f.request).unwrap();
        let reordered = f.reordered();
        assert!(f.policy.vault_approval_pending("op", &reordered).unwrap());
        assert_eq!(f.prepare(&reordered), Err(RuleError::OperationConflict));
        assert_eq!(f.counts(), (1, 0, 0, 0));
        let result = json!({"ok":true,"approval":f.decide()});
        assert_eq!(
            f.policy
                .remember_approval_result("op", &reordered, &result)
                .unwrap(),
            result
        );
        let restart = PolicyStore::new(f.home.path());
        assert_eq!(
            restart.vault_approval_receipt("op", &f.request).unwrap(),
            Some(result.clone())
        );
        assert_eq!(
            restart
                .remember_approval_result(
                    "op",
                    &reordered,
                    &json!({"ok":false,"code":"APPROVAL_NOT_LIVE"})
                )
                .unwrap(),
            result
        );
        // Both projects are registered under this local authority. Changing
        // the target must conflict without returning the first bot's receipt.
        let sibling = f.home.path().join("projects/sibling");
        fs::create_dir(&sibling).unwrap();
        let mut profile: Value = serde_json::from_slice(
            &fs::read(f.home.path().join("projects/w/profile.json")).unwrap(),
        )
        .unwrap();
        profile["workspaceId"] = json!("sibling");
        profile["agentConversationId"] = json!("second-bot");
        fs::write(sibling.join("profile.json"), profile.to_string()).unwrap();
        restart.read_or_register("sibling", AT).unwrap();
        assert_eq!(
            restart.read_existing("sibling").unwrap().conversation_id,
            "second-bot"
        );
        for (k, v) in [
            ("approvalId", json!("other")),
            ("workspaceId", json!("sibling")),
            ("decision", json!("allow_always")),
            ("expectedPolicyRevision", json!(2)),
            ("reviewDigest", Value::Null),
            ("remoteDecision", json!({"device":"other"})),
            ("extra", json!({"a":1,"b":[3,{"x":1,"y":2}]})),
        ] {
            let mut q = f.request.clone();
            q[k] = v;
            assert_eq!(
                restart.vault_approval_receipt("op", &q),
                Err(RuleError::OperationConflict),
                "{decision}/{k}"
            );
        }
        // A missing project fails before lookup, regardless of key existence.
        let missing = f.home.path().join("projects/other");
        let policy = Connection::open_with_flags(
            f.home.path().join("project-runtime/bot-access.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let assert_missing = || {
            assert!(!missing.try_exists().unwrap());
            assert_eq!(
                policy
                    .query_row(
                        "SELECT count(*) FROM access_policy WHERE workspaceId='other'",
                        [],
                        |row| row.get::<_, i64>(0),
                    )
                    .unwrap(),
                0
            );
        };
        assert_missing();
        for key in ["op", "unused"] {
            let mut q = f.request.clone();
            q["workspaceId"] = json!("other");
            q["operationId"] = json!(key);
            assert_eq!(
                restart.vault_approval_receipt(key, &q),
                Err(RuleError::Store(StoreError::NotFound)),
                "{decision}/{key}"
            );
            assert_missing();
        }
        assert_eq!(
            restart.vault_approval_receipt("op", &f.request).unwrap(),
            Some(result)
        );
        assert_eq!(f.prepare(&f.request), Err(RuleError::OperationConflict));
        assert_eq!(f.counts(), (0, 1, 0, 0));
    }
}

#[test]
fn semantic_persistent_approval_activates_once_only_with_the_real_decision() {
    let f = Fixture::new("allow_always");
    f.prepare(&f.request).unwrap();
    let q = f.reordered();
    assert!(f.policy.vault_approval_pending("op", &q).unwrap());
    assert_eq!(f.prepare(&q), Err(RuleError::OperationConflict));
    let activate = |row: &Value| f.policy.activate_vault_approval(&f.row, row, &f.scope, AT);
    let mut fake = f.row.clone();
    fake["state"] = json!("approved");
    fake["decidedBy"] = json!("local_ui");
    fake["decisionReason"] = json!("local_user_allowed_always");
    fake["decidedAt"] = json!(AT);
    assert!(activate(&fake).is_err());
    let decided = f.decide();
    let db = f.db();
    let binding: String = db
        .query_row("SELECT binding FROM vault_approval_intents", [], |r| {
            r.get(0)
        })
        .unwrap();
    for (key, v) in [
        ("fingerprint", json!("peer-json:2:vault-approval:unknown")),
        (
            "fingerprint",
            json!(format!("peer-json:1:routine:{}", "a".repeat(64))),
        ),
        ("operationId", json!("other")),
        ("workspace", json!("other")),
        ("policyRevision", json!(2)),
    ] {
        let mut bad: Value = serde_json::from_str(&binding).unwrap();
        bad[key] = v;
        db.execute(
            "UPDATE vault_approval_intents SET binding=?",
            [bad.to_string()],
        )
        .unwrap();
        assert!(activate(&decided).is_err());
        assert_eq!(f.counts(), (1, 0, 0, 0));
    }
    db.execute("UPDATE vault_approval_intents SET binding=?", [binding])
        .unwrap();
    let mut wrong = decided.clone();
    wrong["argsDigest"] = json!("b".repeat(64));
    assert!(activate(&wrong).is_err());
    assert!(
        f.policy
            .activate_vault_approval(&f.row, &decided, &f.scope, "2031-01-01T00:00:00Z")
            .is_err()
    );
    let rule = activate(&decided).unwrap();
    assert!(activate(&decided).is_err());
    let result = PolicyStore::new(f.home.path())
        .vault_approval_receipt("op", &q)
        .unwrap()
        .unwrap();
    assert_eq!(result["ruleId"], rule.id);
    assert_eq!(result["approval"], decided);
    assert_eq!(f.counts(), (0, 1, 1, 1));
}

#[test]
fn semantic_corrupt_terminal_and_cross_domain_keys_never_fall_through() {
    let f = Fixture::new("deny");
    let fail = json!({"ok":false,"code":"APPROVAL_NOT_LIVE"});
    assert_eq!(
        f.policy.remember_approval_result("op", &f.request, &fail),
        Err(RuleError::OperationConflict)
    );
    f.prepare(&f.request).unwrap();
    assert_eq!(
        f.policy.remember_image_revocation("op", &f.request, &fail),
        Err(RuleError::OperationConflict)
    );
    f.policy
        .remember_image_revocation("other", &f.request, &fail)
        .unwrap();
    let db = f.db();
    let result = json!({"ok":true,"approval":f.decide()});
    f.policy
        .remember_approval_result("op", &f.request, &result)
        .unwrap();
    let mut changed = result.clone();
    changed["approval"]["approvalId"] = json!("other");
    for body in [
        "{".to_owned(),
        "null".to_owned(),
        r#"{"ok":true}"#.to_owned(),
        changed.to_string(),
        r#"{"ok":true,"ok":false,"code":"x"}"#.to_owned(),
    ] {
        db.execute(
            "UPDATE vault_rule_operations SET receipt=? WHERE operation_id='op'",
            [body],
        )
        .unwrap();
        assert_eq!(
            f.policy.vault_approval_receipt("op", &f.request),
            Err(RuleError::OperationConflict)
        );
        assert_eq!(
            f.policy.remember_approval_result("op", &f.request, &result),
            Err(RuleError::OperationConflict)
        );
        assert_eq!(
            f.policy
                .image_revocation_receipt("other", &f.request)
                .unwrap(),
            Some(fail.clone())
        );
        assert_eq!(f.counts(), (0, 2, 0, 0));
    }
}

#[test]
fn semantic_legacy_choice_retains_original_digest_and_failed_receipt() {
    let f = Fixture::new("deny");
    f.prepare(&f.request).unwrap();
    let db = f.db();
    let original: String = db
        .query_row("SELECT binding FROM vault_approval_intents", [], |r| {
            r.get(0)
        })
        .unwrap();
    let mut binding: Value = serde_json::from_str(&original).unwrap();
    use sha2::{Digest, Sha256};
    let old = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&f.request).unwrap())
    );
    binding["fingerprint"] = json!(old);
    db.execute(
        "UPDATE vault_approval_intents SET binding=?",
        [binding.to_string()],
    )
    .unwrap();
    assert_eq!(
        f.policy.vault_approval_pending("op", &f.reordered()),
        Err(RuleError::OperationConflict)
    );
    assert!(f.policy.vault_approval_pending("op", &f.request).unwrap());
    let fail = json!({"ok":false,"code":"APPROVAL_NOT_LIVE"});
    f.policy
        .remember_approval_result("op", &f.request, &fail)
        .unwrap();
    assert_eq!(
        db.query_row("SELECT fingerprint FROM vault_rule_operations", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        old
    );
    assert_eq!(
        f.policy.vault_approval_receipt("op", &f.request).unwrap(),
        Some(fail)
    );
    assert_eq!(
        f.policy.vault_approval_receipt("op", &f.reordered()),
        Err(RuleError::OperationConflict)
    );
    assert_eq!(f.counts(), (0, 1, 0, 0));
}

#[test]
fn semantic_receipt_isolated_after_subject_change() {
    let f = Fixture::new("allow_once");
    f.prepare(&f.request).unwrap();
    let result = json!({"ok":true,"approval":f.decide()});
    let saved = f
        .policy
        .remember_approval_result("op", &f.request, &result)
        .unwrap();
    assert!(saved == result);
    assert!(saved["approval"]["conversationId"] == "bot");
    assert_eq!(f.counts(), (0, 1, 0, 0));

    let current = f.rebind();

    // One lookup only. Never print the receipt.
    let observed = current.vault_approval_receipt("op", &f.request);
    if let Ok(Some(value)) = &observed {
        if value == &saved {
            panic!("isolation failure: returned the entire prior principal receipt");
        }
        panic!("unexpected receipt after subject change");
    }
    assert_hidden(observed);
}

fn assert_hidden<T>(observed: Result<T, RuleError>) {
    assert!(matches!(
        observed,
        Err(RuleError::Store(peer_store::StoreError::OutOfScope))
    ));
}

impl Fixture {
    // Synthetic same-revision rebind as in policy/receipt_tests.rs.
    fn rebind(&self) -> PolicyStore {
        let path = self.home.path().join("projects/w/profile.json");
        let mut profile: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        profile["agentConversationId"] = json!("successor");
        fs::write(path, profile.to_string()).unwrap();
        let db = Connection::open_with_flags(
            self.home.path().join("project-runtime/bot-access.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();
        assert_eq!(
            db.execute(
                "UPDATE access_policy SET conversationId='successor'
                 WHERE workspaceId='w' AND conversationId='bot' AND revision=1",
                [],
            )
            .unwrap(),
            1
        );
        drop(db);
        let current = PolicyStore::new(self.home.path());
        let authority = current.read_existing("w").unwrap();
        assert!(authority.conversation_id == "successor");
        assert_eq!(authority.revision, 1);
        current
    }

    fn observer(&self) -> Connection {
        Connection::open_with_flags(
            self.home.path().join("project-runtime/vault.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap()
    }

    fn assert_hidden_on_all_reads(&self, store: &PolicyStore) {
        assert_hidden(store.approval_replay("op", &self.request));
        assert_hidden(store.vault_approval_receipt("op", &self.request));
        assert_hidden(store.vault_approval_pending("op", &self.request));
        assert_hidden(store.remember_approval_result(
            "op",
            &self.request,
            &json!({"ok":false,"code":"APPROVAL_NOT_LIVE"}),
        ));
    }
}

// Keep one observer open across replays. data_version catches same-value writes.
fn snapshot(db: &Connection) -> (i64, String, String) {
    let version = db
        .query_row("PRAGMA data_version", [], |row| row.get(0))
        .unwrap();
    db.query_row(
        "SELECT fingerprint,receipt FROM vault_rule_operations WHERE operation_id='op'",
        [],
        |row| Ok((version, row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}

#[test]
fn failed_receipt_preserves_original_result_and_rejects_successor() {
    let f = Fixture::new("allow_once");
    f.prepare(&f.request).unwrap();
    let fail = json!({"ok":false,"code":"APPROVAL_NOT_LIVE"});
    let saved = f
        .policy
        .remember_approval_result("op", &f.request, &fail)
        .unwrap();
    assert!(saved == fail);
    let db = f.observer();
    let before = snapshot(&db);
    let stored: Value = serde_json::from_str(&before.2).unwrap();
    assert!(stored["_approvalOwner"] == json!({"workspaceId":"w","parentConversationId":"bot"}));
    let restart = PolicyStore::new(f.home.path());
    let replay = restart.vault_approval_receipt("op", &f.reordered()).unwrap();
    assert!(replay.as_ref() == Some(&fail));
    let replacement = json!({"ok":false,"code":"DIFFERENT"});
    assert!(
        restart
            .remember_approval_result("op", &f.request, &replacement)
            .unwrap()
            == fail
    );
    let mut changed = f.request.clone();
    changed["decision"] = json!("deny");
    assert!(matches!(
        restart.approval_replay("op", &changed),
        Err(RuleError::OperationConflict)
    ));
    let successor = f.rebind();
    f.assert_hidden_on_all_reads(&successor);
    assert_hidden(successor.approval_replay("op", &changed));
    f.assert_hidden_on_all_reads(&restart);
    assert!(snapshot(&db) == before);
    assert_eq!(f.counts(), (0, 1, 0, 0));
}

#[test]
fn legacy_failure_without_bound_owner_is_not_a_vacancy() {
    let f = Fixture::new("deny");
    f.prepare(&f.request).unwrap();
    let fail = json!({"ok":false,"code":"APPROVAL_NOT_LIVE"});
    f.policy
        .remember_approval_result("op", &f.request, &fail)
        .unwrap();
    // Recreate the old two-field shape. Even the original open row is
    // still present by ID, but it has no durable link to this operation.
    assert_eq!(
        f.db()
            .execute(
                "UPDATE vault_rule_operations SET receipt=? WHERE operation_id='op'",
                [fail.to_string()],
            )
            .unwrap(),
        1
    );
    let latest = f.logs.find_project_approval("w", "approval").unwrap();
    assert!(latest.as_ref() == Some(&f.row));
    let db = f.observer();
    let before = snapshot(&db);
    let restart = PolicyStore::new(f.home.path());
    f.assert_hidden_on_all_reads(&restart);
    assert_hidden(f.prepare(&f.request));
    assert!(snapshot(&db) == before);
    assert_eq!(f.counts(), (0, 1, 0, 0));
}

#[test]
fn original_stamped_denial_survives_revision_change_but_not_profile_retirement() {
    let f = Fixture::new("deny");
    f.prepare(&f.request).unwrap();
    let denied = json!({"ok":true,"approval":f.decide()});
    f.policy
        .remember_approval_result("op", &f.request, &denied)
        .unwrap();
    let db = f.observer();
    let before = snapshot(&db);
    // This is also the pre-change receipt format, with no extra metadata.
    assert!(serde_json::from_str::<Value>(&before.2).unwrap() == denied);
    let updated = f
        .policy
        .update_existing("w", 1, LocalAccessLevel::RestrictedLocal, AT)
        .unwrap();
    assert_eq!(updated.revision, 2);
    let replay = f.policy.vault_approval_receipt("op", &f.request).unwrap();
    assert!(replay == Some(denied));
    let path = f.home.path().join("projects/w/profile.json");
    let mut profile: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    profile["status"] = json!("archived");
    fs::write(path, profile.to_string()).unwrap();
    assert!(matches!(
        f.policy.approval_replay("op", &f.request),
        Err(RuleError::Store(peer_store::StoreError::NotFound))
    ));
    assert!(snapshot(&db) == before);
    assert_eq!(f.counts(), (0, 1, 0, 0));
}

#[test]
fn pending_and_persistent_receipts_reject_successor() {
    let pending = Fixture::new("allow_once");
    pending.prepare(&pending.request).unwrap();
    pending.assert_hidden_on_all_reads(&pending.rebind());
    assert_eq!(pending.counts(), (1, 0, 0, 0));

    let f = Fixture::new("allow_always");
    f.prepare(&f.request).unwrap();
    let decided = f.decide();
    f.policy
        .activate_vault_approval(&f.row, &decided, &f.scope, AT)
        .unwrap();
    let db = f.observer();
    let before = snapshot(&db);
    f.assert_hidden_on_all_reads(&f.rebind());
    assert!(snapshot(&db) == before);
    assert_eq!(f.counts(), (0, 1, 1, 1));
}

#[test]
fn worker_mirror_uses_registered_parent_not_child_conversation() {
    let mut f = Fixture::new("deny");
    f.row = f
        .logs
        .open_worker_mirror(
            &HostApproval {
                approval_id: "mirror",
                workspace_id: Some("w"),
                conversation_id: "successor",
                stream_id: "child-turn",
                plan_id: Some("plan"),
                session_id: Some("session"),
                capability_id: "local.file.read",
                args_digest: &"a".repeat(64),
                policy_revision: "bot:w:bot:1",
                created_at: AT,
                deadline_at: Some("2030-01-01T00:00:00Z"),
            },
            peer_store::WorkerApproval {
                tool_call_id: "child-call",
                risk_level: Some("low"),
                review: Some("synthetic"),
                allowed_decisions: &json!(["allow_once", "deny"]),
                task_name: None,
                matter_id: None,
                matter_dispatch_operation: None,
            },
        )
        .unwrap();
    f.request["approvalId"] = json!("mirror");
    f.prepare(&f.request).unwrap();
    let denied = json!({"ok":true,"approval":f.decide()});
    f.policy
        .remember_approval_result("op", &f.request, &denied)
        .unwrap();
    let replay = f.policy.vault_approval_receipt("op", &f.request).unwrap();
    assert!(replay == Some(denied));
    let db = f.observer();
    let before = snapshot(&db);
    f.assert_hidden_on_all_reads(&f.rebind());
    assert!(snapshot(&db) == before);
    assert_eq!(f.counts(), (0, 1, 0, 0));
}
