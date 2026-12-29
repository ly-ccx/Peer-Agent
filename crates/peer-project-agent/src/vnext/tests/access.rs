use super::*;
#[test]
fn r06_permission_and_mailbox_circuit_breaker() {
    use Action::*;
    let (dir, mut k, l) = fixture("peer");
    for i in 2..=58 {
        seed(
            &mut k,
            &l,
            Run {
                matter: &format!("m{i}"),
                run: &format!("r{i}"),
                ..R
            },
            "peer",
        );
    }
    let history = Run {
        matter: "m58",
        run: "r58",
        ..R
    };
    k.settle_run(op("settle"), history, evidence()).unwrap();
    // The fixture uses one timestamp. Active matters break ties by
    // descending number, so verify both the full order and the target.
    let matters = snap(&k, &l).matters;
    assert_eq!(
        matters.iter().map(|m| m.number).collect::<Vec<_>>(),
        (1..=58).rev().collect::<Vec<_>>()
    );
    assert_eq!(matters[0].matter_id, history.matter);
    let base = AuthorizationRequest {
        principal_workspace_id: "w",
        principal_bot_id: "bot",
        caller_kind: CallerKind::ForegroundMainBot {
            logical_conversation_id: &l,
        },
        action: ReadMatter,
        grant: Grant {
            capability: "matter_read",
            resource_scope: "m58",
            expires_at_ms: 300,
            revoked: false,
            access: Access::SessionLocal,
        },
        policy_allowed: true,
        now_ms: 100,
        target: Run {
            version: 2,
            ..history
        },
        session_id: "session-r58",
        attempt_no: 1,
        claim: None,
        new_worktree: false,
    };
    let mut audit = vec![];
    let mut check = |k: &Kernel, q: AuthorizationRequest<'_>, allowed: bool| {
        let v = authorize(k, q, |a| audit.push(a));
        if allowed {
            assert!(v.is_ok())
        } else {
            assert_eq!(v.err(), Some(VNextError::PermissionDenied))
        }
    };
    check(&k, base, true);
    check(
        &k,
        AuthorizationRequest {
            action: GetVerificationDetail,
            grant: Grant {
                capability: GetVerificationDetail.capability(),
                ..base.grant
            },
            ..base
        },
        true,
    );
    for q in [
        AuthorizationRequest {
            principal_bot_id: "other",
            ..base
        },
        AuthorizationRequest {
            principal_workspace_id: "other",
            ..base
        },
        AuthorizationRequest {
            caller_kind: CallerKind::ForegroundMainBot {
                logical_conversation_id: "forged",
            },
            ..base
        },
        AuthorizationRequest {
            caller_kind: CallerKind::BackgroundTaskTurn {
                frozen_matter_id: "other",
                frozen_run_id: "r",
                frozen_epoch: 1,
            },
            ..base
        },
        AuthorizationRequest {
            grant: Grant {
                revoked: true,
                ..base.grant
            },
            ..base
        },
        AuthorizationRequest {
            now_ms: 300,
            ..base
        },
        AuthorizationRequest {
            target: Run {
                epoch: 2,
                ..SETTLED
            },
            ..base
        },
        AuthorizationRequest {
            policy_allowed: false,
            ..base
        },
    ] {
        check(&k, q, false)
    }
    let r = Run {
        run: "active",
        matter: "a",
        ..R
    };
    seed(&mut k, &l, r, "peer");
    k.post_question(op("question"), r, 1, &json!("help"))
        .unwrap();
    let r = Run { version: 2, ..r };
    let receipt = k.claim_due_mail(op("lease"), r, 200).unwrap();
    assert_eq!(receipt, k.claim_due_mail(op("lease"), r, 200).unwrap());
    let [seq, generation, version] = serde_json::from_str(&receipt).unwrap();
    let lease = db::Lease {
        seq,
        generation,
        version,
        owner: "host",
    };
    let q = AuthorizationRequest {
        target: r,
        session_id: "session-active",
        action: AnswerWorker { question_seq: seq },
        grant: Grant {
            capability: "answer_worker",
            resource_scope: "a",
            ..base.grant
        },
        claim: Some(Claim {
            lease,
            operation_key: "answer",
        }),
        ..base
    };
    check(&k, q, true);
    let worker = AuthorizationRequest {
        caller_kind: CallerKind::Worker {
            session_id: q.session_id,
            epoch: 1,
            attempt_no: 1,
        },
        action: ReadWorkerResource,
        grant: Grant {
            capability: "read_worker_resource",
            ..q.grant
        },
        ..q
    };
    check(&k, worker, true);
    check(
        &k,
        AuthorizationRequest {
            caller_kind: CallerKind::Worker {
                session_id: "session-r58",
                epoch: 1,
                attempt_no: 1,
            },
            ..worker
        },
        false,
    );
    check(
        &k,
        AuthorizationRequest {
            caller_kind: worker.caller_kind,
            ..q
        },
        false,
    );
    check(
        &k,
        AuthorizationRequest {
            action: AnswerWorker { question_seq: 2 },
            ..q
        },
        false,
    );
    for (proof, tree, access, ok) in [
        (false, true, Access::FullLocal, false),
        (true, false, Access::FullLocal, false),
        (true, true, Access::Read, false),
        (true, true, Access::SessionLocal, true),
    ] {
        check(
            &k,
            AuthorizationRequest {
                action: UpgradeToWrite {
                    old_worker_stopped_proof: proof,
                },
                grant: Grant {
                    capability: "upgradeToWrite",
                    access,
                    ..q.grant
                },
                new_worktree: tree,
                ..q
            },
            ok,
        )
    }
    let background = CallerKind::BackgroundTaskTurn {
        frozen_matter_id: "a",
        frozen_run_id: "active",
        frozen_epoch: 1,
    };
    let turn = TaskTurn::freeze(
        &k,
        AuthorizationRequest {
            caller_kind: background,
            action: ReadMatter,
            grant: Grant {
                capability: "matter_read",
                ..q.grant
            },
            ..q
        },
        Target {
            workspace: "w",
            run: r,
            mail_seq: Some(seq),
        },
        &Files,
        "rules",
        4096,
        |e| assert!(e.allowed),
    )
    .unwrap();
    turn.answer(
        &mut k,
        AuthorizationRequest {
            caller_kind: background,
            ..q
        },
        &Files,
        &json!("yes"),
        |e| assert!(e.allowed),
    )
    .unwrap();
    assert_eq!(
        answer_worker(&mut k, q, F, &json!("no"), |e| assert!(!e.allowed)),
        Err(VNextError::PermissionDenied)
    );
    {
        k.post_answer(op("answer"), r, lease, &json!("yes"))
            .unwrap();
    }
    assert!(matches!(
        k.post_answer(op("answer"), r, lease, &json!("no")),
        Err(db::Error::OperationConflict)
    ));
    check(&k, q, false);
    assert_eq!(
        snap(&k, &l)
            .mailbox
            .iter()
            .filter(|x| x.kind == "answer")
            .count(),
        1
    );
    k.settle_run(
        op("cancelled"),
        r,
        db::Evidence {
            outcome: "cancelled",
            ..evidence()
        },
    )
    .unwrap();
    check(
        &k,
        AuthorizationRequest {
            target: Run { version: 3, ..r },
            ..q
        },
        false,
    );
    for (limit, progress) in [(3, false), (6, true)] {
        let m = format!("retry-{limit}");
        let r = Run {
            matter: &m,
            run: &m,
            ..R
        };
        seed(&mut k, &l, r, "peer");
        for i in 0..limit {
            assert_eq!(
                k.evaluate_and_record_autonomous_retry(
                    op(&format!("{m}-{i}")),
                    r,
                    i + 1,
                    db::Retry::HandoffRun,
                    progress,
                    false
                )
                .unwrap(),
                "allowed"
            );
        }
        drop(k);
        k = Kernel::open_isolated(dir.path()).unwrap();
        let mut gate = None;
        for i in 0..2 {
            let id = k
                .evaluate_and_record_autonomous_retry(
                    op(&format!("block-{m}-{i}")),
                    r,
                    limit + 1,
                    db::Retry::RevisionRequest,
                    false,
                    false,
                )
                .unwrap();
            assert_eq!(gate.get_or_insert(id.clone()), &id);
        }
        assert!(
            k.reset_retry_budget_on_owner_action(op(&format!("fake-{m}")), r, limit + 1, "fake")
                .is_err()
        );
        let g = gate.unwrap();
        k.answer_decision_gate(
            op(&format!("owner-{m}")),
            &g,
            1,
            &json!([{"continue":true}]),
        )
        .unwrap();
        let c = select(
            &k,
            Target {
                workspace: "w",
                run: r,
                mail_seq: None,
            },
            &Files,
            "host",
            4096,
            100,
        )
        .unwrap();
        assert!(c.untrusted_facts[0].contains("continue"));
    }
    println!(
        "R06 seed=6 audited={} retry limits 3/6 persisted, duplicate answers=0",
        audit.len()
    );
}
