use super::*;
use tempfile::tempdir;

const AT: &str = "2026-12-17T10:00:00Z";

fn fixture(test: impl FnOnce(&NativeProjectHost, &str, &Path)) {
    let home = tempdir().unwrap();
    let project = tempdir().unwrap();
    crate::test_model::seed_injected_model(home.path());
    let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry, profile) = host
        .bind_workspace(project.path(), Some("Maintenance"))
        .unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    host.logical_main(&profile).unwrap();
    assert_eq!(
        host.maintenance_preflight(&entry.workspace_id, AT, None),
        MaintenanceNeed::default()
    );
    test(&host, &entry.workspace_id, project.path());
}

#[test]
fn maintenance_preflight_includes_classic_sessions() {
    fixture(|host, ws, path| {
        let parent = host.logical_main(&host.profiles.read(ws).unwrap()).unwrap();
        host.supervisor()
            .spawn_session(
                SpawnSessionRequest {
                    workspace_id: ws.into(),
                    workspace_path: path.to_path_buf(),
                    parent_conversation_id: parent,
                    anchor_message_ids: vec!["input".into()],
                    input_id: "input".into(),
                    surface: "desktop".to_owned(),
                    title: "Manual Review Task".to_owned(),
                    brief: "Do manual task".to_owned(),
                    kind: "implement".to_owned(),
                    read_only: false,
                    resource_tags: Vec::new(),
                    required_capabilities: vec![],
                    success_criteria: vec![SpawnCriterion {
                        id: Some("m1".to_owned()),
                        kind: "manual".to_owned(),
                        description: "User approves result".to_owned(),
                        command: None,
                        path: None,
                        expect: None,
                    }],
                    priority: "normal".to_owned(),
                    depends_on: vec![],
                    supersedes: None,
                    objective_id: None,
                    isolation: "none".to_owned(),
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: json!({}),
                },
                true,
            )
            .unwrap();
        assert!(host.supervisor().has_classic_session(ws, |_| true));
        assert!(host.maintenance_preflight(ws, AT, None).needs_run);
    });
}

#[test]
fn maintenance_preflight_keeps_worktrees_and_unsettled_matters_visible() {
    fixture(|host, ws, _| {
        let db =
            rusqlite::Connection::open(host.data_home.join(peer_store::matter::MATTER_DATABASE))
                .unwrap();
        db.execute_batch("INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json,cancel_json)
        SELECT 'm',workspace_id,bot_id,logical_conversation_id,1,1,'{}','delivered','research_report',1,1,'{}','{}' FROM logical_conversations;
        INSERT INTO matter_session_owners SELECT scope,'s','m' FROM matters;
        INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state)
        SELECT 'r',scope,'m',1,'s',0,1,'read_only','worktree','research_report','{}','d','settled' FROM matters;
        INSERT INTO run_resources VALUES('r',1,'cleaned',NULL,'{}');").unwrap();
        let mut heartbeat =
            peer_store::matter::v10::WorkspaceHeartbeat::open(&host.data_home).unwrap();
        let mut check = |run| {
            assert_eq!(
                host.maintenance_preflight(ws, AT, Some(&mut heartbeat)),
                MaintenanceNeed {
                    needs_run: run,
                    needs_model: false
                }
            )
        };
        check(false);
        for state in ["live", "unknown", "claimed", "blocked", "cleaned"] {
            db.execute("UPDATE run_resources SET worktree_cleanup_state=?", [state])
                .unwrap();
            check(state != "cleaned");
        }
        db.execute_batch("UPDATE matters SET status='pending'")
            .unwrap();
        check(true);
    });
}

#[test]
fn maintenance_preflight_checks_delivery_digest_purge_and_watches() {
    fixture(|h, w, _| {
        h.inbox
            .update_cursor_document(w, |d| {
                d.pending_deliveries
                    .insert("s".into(), crate::inbox::PendingDelivery::new("r"));
            })
            .unwrap();
        assert!(h.maintenance_preflight(w, AT, None).needs_run);
    });
    fixture(|h, w, _| {
        h.digests.hold(w, None, "digest", None, Some(AT)).unwrap();
        assert!(h.maintenance_preflight(w, AT, None).needs_run);
    });
    fixture(|h, w, _| {
        let scope = crate::bot_memory_scope(&h.data_home, w).unwrap();
        crate::memory::migration::open_memory_governance(&h.data_home)
            .unwrap()
            .begin_purge(&scope, "item-1", 1, &[])
            .unwrap();
        assert!(h.maintenance_preflight(w, AT, None).needs_run);
    });
    for agent in [false, true] {
        fixture(|h, w, _| {
            let probe = if agent {
                json!({"type":"agent","question":"Has Cargo changed?"})
            } else {
                json!({"type":"deterministic","check":"file_hash","spec":{"path":"Cargo.toml"}})
            };
            crate::objectives::ObjectiveStore::new(&h.data_home).create(&crate::objectives::CreateObjectiveRequest{
                workspace_id:w,project_agent_conversation_id:"conv",origin_message_id:"msg",title:"Watch",outcome:"Check manifest",autonomy:"propose",created_by:"user_request",
                watches:vec![json!({"watchId":"watch-1","kind":"schedule","schedule":{"everySeconds":60},"probe":probe})],
                milestones:vec![],success_signals:vec![],budget:Some(Default::default()),deadline:None,request_id:Some("req-1")
            }).unwrap();
            assert_eq!(
                h.maintenance_preflight(w, AT, None),
                MaintenanceNeed {
                    needs_run: true,
                    needs_model: agent
                }
            );
        });
    }
}

#[test]
fn maintenance_preflight_separates_consolidation_from_daily_expiry() {
    fixture(|h, w, path| {
        let before = "2026-12-17T08:00:00Z";
        let store = crate::memory::MemoryStore::new(&h.data_home);
        store
            .write_curated(&crate::memory::WriteCuratedMemoryRequest {
                scope: "project",
                workspace_id: Some(w),
                kind: "fact",
                text: "Uses Cargo",
                trust: "verified",
                source_refs: vec!["ev-1".into()],
                confirmed_count: 1,
                pinned: false,
                anchor_message_id: None,
                expires_at: None,
                topic_key: None,
                topic_value: None,
                file_anchors: None,
            })
            .unwrap();
        assert!(h.maintenance_preflight(w, before, None).needs_run);
        let policy = h.memory_policy(w);
        crate::memory::consolidate::run(
            &h.data_home,
            path,
            &policy,
            parse_iso_ms(before).unwrap(),
            false,
        )
        .unwrap();
        assert!(!h.maintenance_preflight(w, before, None).needs_run);
        assert!(h.maintenance_preflight(w, AT, None).needs_run);
        h.memory_maintenance.run_due(w, path, AT, "09:00").unwrap();
        assert!(!h.maintenance_preflight(w, AT, None).needs_run);
    });
}

#[tokio::test]
async fn run_background_maintenance_guards_empty_roots_and_preserves_positive_memory_and_watches() {
    let cancel = CancellationToken::new();

    // 1. Positive watch path: due deterministic watch still runs, while empty memory roots stay untouched.
    {
        let home = tempdir().unwrap();
        let project = tempdir().unwrap();
        fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"w\"\n",
        )
        .unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = NativeProjectHost::new(home.path(), "test-watch", None).unwrap();
        let (entry, profile) = host
            .bind_workspace(project.path(), Some("WatchPos"))
            .unwrap();
        let ws = entry.workspace_id.as_str();
        host.ensure_lease(ws).unwrap();
        let logical = host.logical_main(&profile).unwrap();

        crate::objectives::ObjectiveStore::new(&host.data_home)
            .create(&crate::objectives::CreateObjectiveRequest {
                workspace_id: ws,
                project_agent_conversation_id: &logical,
                origin_message_id: "msg-1",
                title: "Watch Cargo.toml",
                outcome: "Detect changes",
                autonomy: "propose",
                created_by: "user_request",
                watches: vec![json!({
                    "watchId": "watch-1",
                    "kind": "schedule",
                    "schedule": { "everySeconds": 60 },
                    "probe": { "type": "deterministic", "check": "file_hash", "spec": { "path": "Cargo.toml" } }
                })],
                milestones: vec![],
                success_signals: vec![],
                budget: Some(Default::default()),
                deadline: None,
                request_id: Some("req-watch-pos"),
            })
            .unwrap();

        let _ = fs::remove_dir_all(home.path().join("project-runtime/memory-policy"));
        let rep = host
            .run_background_maintenance(ws, AT, None, &cancel)
            .await
            .unwrap();
        assert_eq!(rep.watch_observations, 1);
        assert!(
            !home
                .path()
                .join("project-runtime/memory-governance.sqlite")
                .exists()
        );
        assert!(
            !home
                .path()
                .join("project-runtime/memory-purge.key")
                .exists()
        );
        assert!(!home.path().join("project-runtime/memory-policy").exists());
        assert!(
            !home
                .path()
                .join("projects")
                .join(ws)
                .join("memory/topics")
                .exists()
        );
        assert!(
            !home
                .path()
                .join("project-runtime")
                .join(ws)
                .join("memory-maintenance.json")
                .exists()
        );
    }

    // 2. Positive memory path + sibling empty workspace isolation:
    //    Workspace A has an expired curated memory -> Step 3 runs normally (no objectives/ created).
    //    Workspace B has zero memory and zero watches -> even though shared memory-governance.sqlite
    //    now exists from Workspace A, Workspace B creates zero memory/topics, zero memory-maintenance.json,
    //    and zero objectives/ directories.
    {
        let home = tempdir().unwrap();
        let proj_a = tempdir().unwrap();
        let proj_b = tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = NativeProjectHost::new(home.path(), "test-mem", None).unwrap();
        let (entry_a, profile_a) = host.bind_workspace(proj_a.path(), Some("MemA")).unwrap();
        let (entry_b, profile_b) = host.bind_workspace(proj_b.path(), Some("EmptyB")).unwrap();
        let ws_a = entry_a.workspace_id.as_str();
        let ws_b = entry_b.workspace_id.as_str();
        host.ensure_lease(ws_a).unwrap();
        host.logical_main(&profile_a).unwrap();
        host.ensure_lease(ws_b).unwrap();
        host.logical_main(&profile_b).unwrap();

        let expired = crate::memory::MemoryStore::new(&host.data_home)
            .write_curated(&crate::memory::WriteCuratedMemoryRequest {
                scope: "project",
                workspace_id: Some(ws_a),
                kind: "fact",
                text: "Temporary migration flag",
                trust: "verified",
                source_refs: vec!["ev-1".into()],
                confirmed_count: 1,
                pinned: false,
                anchor_message_id: None,
                expires_at: Some("2026-12-16T00:00:00Z"),
                topic_key: None,
                topic_value: None,
                file_anchors: None,
            })
            .unwrap();

        let rep_a = host
            .run_background_maintenance(ws_a, AT, None, &cancel)
            .await
            .unwrap();
        // Either consolidation or daily maintenance expires the fact; both paths ran.
        let after = host.memory().get(Some(ws_a), &expired.id).unwrap();
        assert_eq!(after.status, "expired");
        assert!(
            !home
                .path()
                .join("project-runtime")
                .join(ws_a)
                .join("objectives")
                .exists(),
            "memory maintenance must not initialize empty objectives/ directory"
        );
        assert!(
            rep_a.memory_maintained_ids.contains(&expired.id)
                || home
                    .path()
                    .join("project-runtime/memory-governance.sqlite")
                    .exists()
        );

        let rep_b = host
            .run_background_maintenance(ws_b, AT, None, &cancel)
            .await
            .unwrap();
        assert_eq!(rep_b.watch_observations, 0);
        assert!(rep_b.memory_maintained_ids.is_empty());
        assert!(
            !home
                .path()
                .join("projects")
                .join(ws_b)
                .join("memory/topics")
                .exists(),
            "empty sibling workspace must not get memory/topics initialized"
        );
        assert!(
            !home
                .path()
                .join("project-runtime")
                .join(ws_b)
                .join("memory-maintenance.json")
                .exists(),
            "empty sibling workspace must not get memory-maintenance.json initialized"
        );
        assert!(
            !home
                .path()
                .join("project-runtime")
                .join(ws_b)
                .join("objectives")
                .exists(),
            "empty sibling workspace must not get objectives/ initialized"
        );
    }
}
