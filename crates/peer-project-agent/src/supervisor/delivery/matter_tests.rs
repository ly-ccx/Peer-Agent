use super::*;
use crate::matter::{LiveDispatch, MatterService};
use peer_store::matter::{MatterQuery, v10::actor::send_record::read_current_queue};

#[test]
fn original_running_plan_matches_only_its_own_checkpoint_and_lease() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("new");
    let workspace = tempfile::tempdir().unwrap();
    let catalog =
        peer_runtime::manifest::RuntimeInstanceStore::create_isolated_worker_root(&root).unwrap();
    let host = crate::NativeProjectHost::new(&root, "test", None).unwrap();
    let (entry, profile) = host.bind_workspace(workspace.path(), None).unwrap();
    let scope = &entry.workspace_id;
    host.ensure_lease(scope).unwrap();
    let supervisor = host.supervisor();
    let turn = LiveDispatch {
        scope,
        workspace: workspace.path(),
        conversation_id: profile.agent_conversation_id.as_deref().unwrap(),
        anchors: &[],
        holds_lease: true,
    };
    let args = json!({
        "operationId": "dispatch", "title": "Isolated research", "goal": "Verify original plan.",
        "doneMeans": ["Read back the queue."], "specBody": "Specification.\n",
        "deliveryContract": "research_report", "workspaceMode": "read_only", "isolation": "none"
    });
    let opened = MatterService::new(&root)
        .dispatch_supervised(supervisor, &turn, &args)
        .unwrap();
    let session = opened["runId"].as_str().unwrap();
    let matter = opened["matterId"].as_str().unwrap();
    let store = super::super::checkpoint::worker_store(&root);
    let observe = || store.require(scope, MatterQuery::worker_followup(matter, session, 0));
    assert!(observe().is_err());
    let plan = supervisor.find_plan_by_session(scope, session).unwrap();
    let proof = supervisor.bound_worker_preflight(&plan).unwrap().unwrap();
    let now = || chrono::Utc::now().timestamp_millis();
    let lease = store.claim_preflight_worker(&proof, now()).unwrap();
    let episode = supervisor
        .register_episode(&plan, &CancellationToken::new())
        .unwrap();
    let start = supervisor
        .begin_worker_start(&plan, &episode.0.key, scope)
        .unwrap()
        .unwrap();
    let instance = plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["instanceId"]
        .as_str()
        .unwrap();
    supervisor
        .recheck_worker_start(Some(&start), scope, instance)
        .unwrap();
    let original = observe().unwrap();
    {
        let _transition = supervisor.transitions.try_lock().unwrap();
        let active = supervisor.followup_episode(session, 0).unwrap();
        assert!(original.matches_episode(&active.key));
        let mut replaced = active.key.clone();
        replaced.generation.push_str("-next");
        assert!(!original.matches_episode(&replaced));
        assert!(supervisor.followup_episode(session, 1).is_none());
        assert!(active.try_hold_start(&root, "another-workspace").is_none());
        let bot = profile.registration_id.as_deref().unwrap();
        assert!(
            catalog
                .try_hold_worker_start(&start, &episode.0.key, scope, "other")
                .is_err()
        );
        let _pin = active.try_hold_start(&root, scope).unwrap();
        assert!(
            DirectoryLock::acquire(
                &supervisor.profiles.profile_file(scope),
                Duration::ZERO,
                None
            )
            .is_err()
        );
        assert!(episode.0.try_hold_start(&root, scope).is_none());
        assert!(
            catalog
                .try_hold_worker_start(&start, &episode.0.key, scope, bot)
                .is_err()
        );
    }
    assert!(
        store
            .require(scope, MatterQuery::worker_followup(matter, session, 1))
            .is_err()
    );
    assert!(
        store
            .require(scope, MatterQuery::worker_followup(matter, "foreign", 0))
            .is_err()
    );
    let db = rusqlite::Connection::open_with_flags(
        root.join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let tickets = || {
        db.query_row("SELECT count(*) FROM control_operations", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    let initial = tickets();
    let verify = |original: &peer_store::matter::v10::WorkerFollowup| {
        store.write(scope, |tx| tx.verify_worker_followup(original))
    };
    verify(&original).unwrap();
    let queue = || {
        read_current_queue(
            &root,
            scope.clone(),
            DeliveryTargetKind::MatterRun,
            session.into(),
        )
        .unwrap()
    };
    let before = queue();
    let req = WorkerSendRequest {
        workspace_id: scope.clone(),
        target_id: session.into(),
        matter_id: Some(matter.into()),
        operation_id: "ordinary".into(),
        target_kind: WorkerDeliveryTargetKind::MatterRun,
        text: "  follow up  ".into(),
        intent: Some(WorkerDeliveryIntent::Followup),
        expected_epoch: Some(0),
        ..Default::default()
    };
    let blocked = || {
        assert_eq!(
            supervisor
                .deliver_worker_message(&req, DeliverySenderKind::User, "owner:desktop", false)
                .unwrap_err()
                .code,
            "worker_delivery_unconfirmed"
        )
    };
    blocked();
    verify(&original).unwrap();
    assert_eq!(queue(), before);
    catalog
        .begin_login(instance, catalog.list().unwrap().revision)
        .unwrap();
    assert!(
        supervisor
            .recheck_worker_start(Some(&start), scope, instance)
            .is_err()
    );
    {
        let _transition = supervisor.transitions.try_lock().unwrap();
        assert!(episode.0.try_hold_start(&root, scope).is_none());
    }
    blocked();
    verify(&original).unwrap();
    assert_eq!(tickets(), initial);
    let mut changed = supervisor.find_plan_by_session(scope, session).unwrap();
    // Even unchanged execution facts do not allow accepting n+1.
    supervisor.write_checkpoint(&changed).unwrap();
    assert!(verify(&original).is_err());
    let next = observe().unwrap();
    changed = supervisor.find_plan_by_session(scope, session).unwrap();
    changed["delegationOrigin"]["executionGeneration"] = json!("replacement");
    supervisor.write_checkpoint(&changed).unwrap();
    assert!(verify(&original).is_err());
    assert!(verify(&next).is_err());
    let current = observe().unwrap();
    verify(&current).unwrap();
    store
        .release_run_lease(scope, &lease.run_id, lease.fencing_token, now())
        .unwrap();
    assert!(verify(&current).is_err());
    blocked();
    assert_eq!(queue(), before);
    assert_eq!(tickets(), initial);
}
