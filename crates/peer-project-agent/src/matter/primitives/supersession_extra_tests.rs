use super::*;

#[test]
fn fixture_refresh_lease_renews_own_expired_lease_and_never_bypasses_fences() {
    let open_db = |f: &Fixture| {
        rusqlite::Connection::open(f.home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap()
    };

    // 1. Reproduce the exact Windows CI failure (`workspace_writer.lease_until` expiring
    //    on our own held lease after >15s of `git` subprocesses):
    //    - Raw `dispatch_supervised` and `handoff_supervised` MUST fail closed with
    //      `MatterError::Store(MatterStoreError::Unavailable)` (from `v10::Error::Fenced`).
    //    - `Fixture::try_refresh_lease` MUST renew our own held lease, after which both
    //      `dispatch_supervised` and `handoff_supervised` succeed cleanly.
    {
        let f = Fixture::new();
        let turn = f.retry_turn();
        let db = open_db(&f);
        db.execute(
            "UPDATE workspace_writer SET lease_until = 1 WHERE workspace_id = ?",
            [&f.scope],
        )
        .unwrap();
        drop(db);

        let raw_dispatch = f.service.dispatch_supervised(
            f.supervisor(),
            &turn,
            &json!({
                "operationId": "fenced-dispatch",
                "title": "Fenced Dispatch",
                "goal": "Confirm expired lease fails closed",
                "doneMeans": "Fence blocks write",
                "deliveryContract": "research_report",
                "isolation": "read_only",
                "specBody": "Expired writer lease must fence."
            }),
        );
        assert!(
            matches!(
                raw_dispatch,
                Err(MatterError::Store(MatterStoreError::Unavailable))
            ),
            "expired own lease must fail closed on dispatch_supervised: {raw_dispatch:?}"
        );

        let raw_handoff = f.service.handoff_supervised(
            f.supervisor(),
            &turn,
            &json!({
                "matterId": f.matter,
                "operationId": "fenced-handoff",
                "brief": "Expired writer lease must fence."
            }),
        );
        assert!(
            matches!(
                raw_handoff,
                Err(MatterError::Store(MatterStoreError::Unavailable))
            ),
            "expired own lease must fail closed on handoff_supervised: {raw_handoff:?}"
        );

        f.try_refresh_lease()
            .expect("refreshing own still-held lease must succeed");

        let ok_dispatch = f
            .service
            .dispatch_supervised(
                f.supervisor(),
                &turn,
                &json!({
                    "operationId": "refreshed-dispatch",
                    "title": "Refreshed Dispatch",
                    "goal": "Confirm refreshed lease succeeds",
                    "doneMeans": "Dispatch succeeds",
                    "deliveryContract": "research_report",
                    "isolation": "read_only",
                    "specBody": "Refreshed writer lease succeeds."
                }),
            )
            .expect("dispatch_supervised must succeed after refreshing own lease");
        let ok_handoff = f
            .service
            .handoff_supervised(
                f.supervisor(),
                &turn,
                &json!({
                    "matterId": ok_dispatch["matterId"],
                    "operationId": "refreshed-handoff",
                    "brief": "Refreshed writer lease allows handoff."
                }),
            )
            .expect("handoff_supervised must succeed after refreshing own lease");
        assert_ne!(ok_handoff["runId"], ok_dispatch["runId"]);
    }

    // 2. Competing active writer (`owner = 'other-host'`, `lease_until > now`):
    //    `try_refresh_lease` MUST fail closed (`LEASE_REQUIRED`) and preserve the fence.
    {
        let f = Fixture::new();
        let far_future = now_ms() + 60_000;
        let db = open_db(&f);
        db.execute(
            "UPDATE workspace_writer SET owner = 'other-host', lease_until = ?1 WHERE workspace_id = ?2",
            rusqlite::params![far_future, &f.scope],
        )
        .unwrap();
        drop(db);

        let err = f.try_refresh_lease().unwrap_err();
        assert_eq!(err.code, "LEASE_REQUIRED");
        let k = peer_store::matter::v10::MatterKernelV10::open_live(f.home.path()).unwrap();
        assert_eq!(
            k.workspace_writer_state(&f.scope).unwrap().unwrap().owner,
            "other-host"
        );
        let fenced = f.service.handoff_supervised(
            f.supervisor(),
            &f.retry_turn(),
            &json!({
                "matterId": f.matter,
                "operationId": "other-owner-active-handoff",
                "brief": "Must remain fenced."
            }),
        );
        assert!(
            matches!(
                fenced,
                Err(MatterError::Store(MatterStoreError::Unavailable))
            ),
            "competing active writer must stay fenced: {fenced:?}"
        );
    }

    // 3. Competing expired writer (`owner = 'other-host'`, `lease_until = 1`):
    //    `try_refresh_lease` MUST still fail closed and never steal another owner's row.
    {
        let f = Fixture::new();
        let db = open_db(&f);
        db.execute(
            "UPDATE workspace_writer SET owner = 'other-host', lease_until = 1 WHERE workspace_id = ?",
            [&f.scope],
        )
        .unwrap();
        drop(db);

        let err = f.try_refresh_lease().unwrap_err();
        assert_eq!(err.code, "LEASE_REQUIRED");
        let k = peer_store::matter::v10::MatterKernelV10::open_live(f.home.path()).unwrap();
        assert_eq!(
            k.workspace_writer_state(&f.scope).unwrap().unwrap().owner,
            "other-host"
        );
    }

    // 4. Paused workspace (`mode = 'paused'`):
    //    `try_refresh_lease` MUST fail closed and never bypass paused mode.
    {
        let f = Fixture::new();
        let db = open_db(&f);
        db.execute(
            "UPDATE workspace_writer SET mode = 'paused' WHERE workspace_id = ?",
            [&f.scope],
        )
        .unwrap();
        drop(db);

        let err = f.try_refresh_lease().unwrap_err();
        assert_eq!(err.code, "LEASE_REQUIRED");
        let k = peer_store::matter::v10::MatterKernelV10::open_live(f.home.path()).unwrap();
        assert_eq!(
            k.workspace_writer_state(&f.scope).unwrap().unwrap().mode,
            peer_store::matter::v10::WorkspaceMode::Paused
        );
    }

    // 5. Released / unheld host lease:
    //    `try_refresh_lease` MUST fail closed without silently re-acquiring the lease.
    {
        let f = Fixture::new();
        f.host.release_lease(&f.scope).unwrap();
        assert!(!f.host.holds_lease(&f.scope));

        let err = f.try_refresh_lease().unwrap_err();
        assert_eq!(err.code, "LEASE_REQUIRED");
        assert!(
            !f.host.holds_lease(&f.scope),
            "try_refresh_lease must never silently re-acquire a released lease"
        );
    }
}

#[test]
fn presentation_reflects_resuming_and_blocked_gate_continuation() {
    use crate::vnext::projection::{MatterPresentationInput, build_matter_presentation};
    use peer_protocol::projection::{
        MatterPresentationPhase as Phase, MatterPresentationTone as Tone,
        PresentationActionKind as Kind,
    };

    let resuming = build_matter_presentation(&MatterPresentationInput {
        matter_id: "m-61".into(),
        number: 61,
        matter_status: "waiting".into(),
        run_state: Some("waiting".into()),
        gate_continuation_state: Some("pending".into()),
        ..Default::default()
    });
    assert_eq!(resuming.phase, Phase::Running);
    assert_eq!(resuming.tone, Tone::Active);
    assert_eq!(resuming.badge_label.zh, "推进中");

    let resuming_answer = build_matter_presentation(&MatterPresentationInput {
        matter_id: "m-61".into(),
        number: 61,
        matter_status: "waiting".into(),
        run_state: Some("waiting".into()),
        resuming_after_decision: true,
        ..Default::default()
    });
    assert_eq!(resuming_answer.phase, Phase::Running);
    assert_eq!(resuming_answer.tone, Tone::Active);
    assert_eq!(resuming_answer.badge_label.zh, "推进中");

    let blocked = build_matter_presentation(&MatterPresentationInput {
        matter_id: "m-61".into(),
        number: 61,
        matter_status: "waiting".into(),
        run_state: Some("waiting".into()),
        gate_continuation_state: Some("unknown".into()),
        ..Default::default()
    });
    assert_eq!(blocked.phase, Phase::Failed);
    assert_eq!(blocked.tone, Tone::Danger);
    assert_eq!(blocked.badge_label.zh, "续跑受阻");
    assert!(blocked.actions.iter().any(|a| a.kind == Kind::RerunMatter));
    assert!(blocked.actions.iter().any(|a| a.kind == Kind::CloseMatter));
}

#[test]
fn report_content_progress_still_stops_after_six() {
    let f = Fixture::new();
    for i in 1..=6 {
        assert!(f.revise(&format!("report-{i}"), "parent_bot")["circuitBreakerTripped"].is_null());
        let w = MatterFiles::new(f.home.path())
            .write_run_report(&f.matter, &f.run, i, &format!("verified directory {i}"))
            .unwrap();
        f.service
            .register(&f.scope, &f.matter, "report", &f.run, i as i64, &w)
            .unwrap();
    }
    let end = f.revise("limit", "parent_bot");
    assert_eq!(end["noProgressStreak"], 0);
    assert_eq!(end["autonomousStreak"], 6);
}
