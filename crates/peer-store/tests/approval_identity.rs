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
        for (k, v) in [
            ("approvalId", json!("other")),
            ("workspaceId", json!("other")),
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
                Err(RuleError::OperationConflict)
            );
        }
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
