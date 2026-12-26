//! Reconstruct the v9 physical snapshot in the fixture's isolated home.
// The v10 seed is used only to allocate real Git/Worker resources.
use super::*;
use peer_store::matter::{MATTER_DATABASE, MatterStore, v10::cutover::OfflineIsolation};
use rusqlite::{Connection, params};

pub(super) fn install(f: &Fixture, opened: &Value, p: &Value) {
    install_case(f, opened, p, "failed", false, false)
}
fn install_case(
    f: &Fixture,
    opened: &Value,
    p: &Value,
    status: &str,
    pending: bool,
    expect_paused: bool,
) {
    let home = f._home.path();
    let session = f.run(opened);
    let matter = matter_id(opened).unwrap();
    let original = f.plan(opened);
    let b = &original["deliveryBinding"];
    let tree = b["worktreePath"].as_str().unwrap();
    let at = "2026-12-11T00:00:00.000Z";
    let mut doc = f
        .service
        .store
        .require(&f.scope, peer_store::matter::MatterQuery::get(matter))
        .unwrap();
    for key in [
        "activeRunId",
        "cancelledRunId",
        "cancelCleanupRunId",
        "waiting",
    ] {
        doc.as_object_mut().unwrap().remove(key);
    }
    doc["status"] = json!("cancelled");
    doc["cancelSettling"] = json!(false);
    doc["deliveryHistory"] = json!([]);
    doc["lastEffectiveChangeAt"] = json!(at);
    doc["updatedAt"] = json!(at);
    doc["createdAt"] = json!(at);
    let run = json!({"runId":session,"workspaceId":f.scope,"sessionId":session,"planId":p["planId"],"followUpEpoch":0,"attemptNo":1,"briefRevision":p["delegationOrigin"]["matterBriefRevision"],
        "workerConversationId":p["delegationOrigin"]["workerConversationId"],"role":"worker","executionMode":"write","state":"settled","hostStatus":status,"startedAt":at,"endedAt":at,
        "failureCode":p["failure"]["code"],"git":{"repo":b["repoRoot"],"baseBranch":b["targetBranch"],"baseSha":b["baselineCommit"],"taskBranch":b["branch"],"isolation":"worktree"}});
    // v9 had an indexed physical root. The v10 allocator above does not
    // create one, so reconstruct that historical registration explicitly.
    f.host
        .conversations()
        .create_project_conversation(
            &peer_store::NewProjectConversation {
                id: Some(&f.parent),
                title: "Legacy parent",
                workspace_id: &f.scope,
                workspace_path: f.repo.path().to_str(),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: at,
            },
            None,
            None,
        )
        .unwrap();
    f.host.close();
    peer_store::matter::v10::evict_actor(home);
    let path = home.join(MATTER_DATABASE);
    let old = Connection::open(&path).unwrap();
    assert_eq!(
        old.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(old);
    fs::rename(&path, home.join("seed.sqlite")).unwrap();
    MatterStore::new(home).create_legacy_fixture().unwrap();
    let db = Connection::open(&path).unwrap();
    db.execute(
        "INSERT INTO matters(matter_id,scope,number,document) VALUES(?,?,1,?)",
        params![matter, f.scope, doc.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO matter_session_owners VALUES(?,?,?)",
        params![f.scope, session, matter],
    )
    .unwrap();
    db.execute("INSERT INTO matter_runs(matter_id,scope,session_id,follow_up_epoch,document) VALUES(?,?,?,0,?)",params![matter,f.scope,session,run.to_string()]).unwrap();
    if pending {
        db.execute("INSERT INTO control_operations VALUES(?,'host','test-stop','stop_run','hash','unknown',?,NULL,1)",params![f.scope,matter]).unwrap();
    }
    let contract =
        json!({"deliveryContract":"code_patch","base_ref":b["baselineCommit"]}).to_string();
    db.execute(
        "INSERT INTO matter_contracts VALUES(?,?,?,?)",
        params![
            f.scope,
            session,
            contract,
            crate::sha256_hex(contract.as_bytes())
        ],
    )
    .unwrap();
    drop(db);
    let meta = json!({"contractDigest":crate::sha256_hex(contract.as_bytes()),"executionContract":serde_json::from_str::<Value>(&contract).unwrap(),"sessionId":session,"runId":session,"epoch":0,"baseSha":b["baselineCommit"],"worktree":tree,"worktreeIdentity":peer_store::matter::matter_directory_identity(Path::new(tree)),"unknownOutcome":false,"externalSessionAlive":false});
    peer_store::MatterFiles::new(home)
        .write_run_meta(matter, &session, &meta.to_string())
        .unwrap();
    let dir = home.join("goal-plans");
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join(format!("{}.json", p["planId"].as_str().unwrap()));
    let mut plan = p.clone();
    plan["goal"] = json!("PRIVATE-LEGACY-PLAN-BODY");
    fs::write(&source, plan.to_string()).unwrap();
    fs::write(
        home.join("conversations")
            .join(format!("{}.jsonl", f.parent)),
        format!("{{\"id\":\"seed-message\",\"createdAt\":\"{at}\",\"kind\":\"user_input\"}}\n"),
    )
    .unwrap();
    let offline = OfflineIsolation::acquire(home, true, true, true).unwrap();
    let source_snapshot = crate::vnext::offline::snapshot(&offline).unwrap();
    crate::vnext::offline::migrate(&offline).unwrap();
    let kernel = offline.installed_kernel().unwrap();
    let reports = kernel.verify_shadow(&source_snapshot).unwrap();
    let paused = reports[0].quarantined();
    assert_eq!(paused, expect_paused, "{reports:?}");
    assert_eq!(
        reports[0].unknown,
        if paused { 1 } else { 0 },
        "{reports:?}"
    );
    drop(kernel);
    drop(offline);
    assert_eq!(fs::read_to_string(&source).unwrap(), plan.to_string());
    let db =
        Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(db.query_row("SELECT (SELECT count(*) FROM worker_checkpoints)+(SELECT count(*) FROM dispatch_preparations)+(SELECT count(*) FROM legacy_map WHERE proof_json LIKE '%PRIVATE-LEGACY-PLAN-BODY%')",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    assert_eq!(
        db.query_row(
            "SELECT disposition FROM legacy_map WHERE kind='run'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        if paused { "unknown" } else { "archive" }
    );
    assert_eq!(
        db.query_row(
            "SELECT mode FROM workspace_writer WHERE workspace_id=?",
            [&f.scope],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        if paused { "paused" } else { "active" }
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM legacy_map WHERE kind='worktree_resource'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        i64::from(!paused)
    );
    assert_eq!(db.query_row("SELECT (SELECT count(*) FROM matter_results)+(SELECT count(*) FROM worker_mailbox)+(SELECT count(*) FROM timeline_outbox WHERE entity_kind!='legacy')",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    drop(db);
    f.host.ensure_lease(&f.scope).unwrap();
}

pub(super) fn blocked(f: &Fixture, opened: &Value, p: &Value) {
    install_case(f, opened, p, "failed", false, true);
    assert_blocked(f, opened);
}
fn assert_blocked(f: &Fixture, opened: &Value) {
    let session = f.run(opened);
    let sup = f.host.supervisor();
    assert!(sup.legacy_cleanup_projection(&f.scope, &session).is_err());
    let denied = sup
        .cleanup_matter_worktree(
            &f.scope,
            &session,
            matter_id(opened).unwrap(),
            true,
            Some(true),
            None,
        )
        .unwrap_err();
    assert_eq!(denied.code, "worktree_cleanup_reconciliation_required");
    assert!(f.service.cancel_supervised(sup,&f.scope,true,&json!({"matterId":matter_id(opened).unwrap(),"operationId":"blocked-cleanup","cleanupWorktree":true,"force":true,"reason":"discard"})).is_err());
}
#[test]
fn missing_result_archive_requires_negative_terminal_outcome_and_no_pending_effects() {
    for (status, pending) in [("cancelled", false), ("completed", false), ("failed", true)] {
        let f = Fixture::new(true);
        let opened = f.dispatch("worktree", "worktree", None);
        let (tree, branch) = f.tree(&opened);
        f.fail(&opened);
        let mut p = f.plan(&opened);
        seed_native_scope_failure(&f.host, &mut p, true);
        let paused = pending || status == "completed";
        install_case(&f, &opened, &p, status, pending, paused);
        if paused {
            assert_blocked(&f, &opened);
            assert!(tree.exists());
            assert!(!git(f.repo.path(), &["branch", "--list", &branch]).is_empty());
        } else {
            let db = Connection::open_with_flags(
                f._home.path().join(MATTER_DATABASE),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let business = || {
                db.query_row("SELECT json_array(revision,brief_revision,activity_seq,(SELECT count(*) FROM matter_results),(SELECT count(*) FROM worker_mailbox),(SELECT count(*) FROM timeline_outbox),(SELECT count(*) FROM control_operations),(SELECT version FROM matter_runs)) FROM matters",[],|r|r.get::<_,String>(0)).unwrap()
            };
            let before = business();
            assert_eq!(
                f.host
                    .supervisor()
                    .legacy_cleanup_projection(&f.scope, &f.run(&opened))
                    .unwrap()["status"],
                status
            );
            f.host
                .supervisor()
                .cleanup_matter_worktree(
                    &f.scope,
                    &f.run(&opened),
                    matter_id(&opened).unwrap(),
                    true,
                    Some(true),
                    None,
                )
                .unwrap()
                .unwrap();
            assert_eq!(before, business());
            f.assert_removed(&tree, &branch);
        }
    }
}
