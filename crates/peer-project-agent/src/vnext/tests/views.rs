use super::*;
use db::{importer::*, legacy_archive::*};
#[test]
fn vnext_projection_semantics_and_recovery() {
    use projection::*;
    for no_reply in [false, true] {
        let (_dir, k, l) = fixture("peer");
        let mut h = VNextHost {
            kernel: k,
            hook: (),
        };
        let id = h.settle(op("settle"), R, evidence()).unwrap();
        let review = ProjectionVerification {
            status: ProjectionStatus::Rejected,
            delivery_validity: ProjectionValidity::Valid,
            l1: GateState::Passed,
            l2: Some(ReviewState::Rejected),
            reason_codes: vec![],
        };
        h.record_review(op("review"), SETTLED, &id, 1, &review)
            .unwrap();
        let c = claim(&mut h.kernel, &l, 100);
        h.finish(
            op("finish"),
            target(),
            &c,
            &Files,
            if no_reply {
                Reply::NoReply
            } else {
                Reply::Summary("receipt")
            },
        )
        .unwrap();
        let p = super::projection(&h.kernel, &l);
        assert!(p.rail[0].folded_into_message_id.is_none());
        assert!(foreground(&p, &[]).is_empty());
        assert_eq!(foreground(&p, &["m"]).len(), 1);
        if no_reply {
            assert!(h.flush(F, &l).unwrap().is_none());
            continue;
        }
        let _msg = h.flush(F, &l).unwrap().unwrap();
        let p = super::projection(&h.kernel, &l);
        assert_eq!(foreground(&p, &[]), ["receipt"]);
        // ADR 164 §3.6 / §5.4: Once acked into natural main-chat timeline, Matter never stays in snapshot.rail.
        assert!(
            p.rail.iter().all(|r| r.result_id != p.items[0].result_id),
            "acked Matter must not remain in snapshot.rail: {:?}",
            p.rail
        );
        assert_eq!(
            p.items[0].presentation.phase,
            MatterPresentationPhase::Failed
        );
        assert_eq!(p.items[0].presentation.tone, MatterPresentationTone::Danger);
        assert_eq!(p.items[0].presentation.badge_label.zh, "核对未通过");
        assert_eq!(p.items[0].display.zh, "#1 核对未通过，已汇报结果");
        assert_eq!(
            p.items[0].display.en,
            "#1 Verification failed, receipt delivered"
        );
        assert_eq!(p.snapshot_seq, snap(&h.kernel, &l).snapshot_seq as u64);
        assert!(!json!(p).to_string().contains("peer · completed"));
        let main = Main {
            workspace: "w",
            bot: "bot",
            logical: &l,
        };
        let q = ReadProjectionV1Request {
            workspace_id: "w".into(),
            bot_id: "bot".into(),
            logical_conversation_id: l.clone(),
            limit: 1,
            locale: "zh".into(),
            after_seq: None,
            cursor: None,
        };
        let feeds = ["bot_bus", "event_waits", "quiet_turn"]
            .into_iter()
            .map(|source| Feed {
                scope: main,
                source,
                watermark: 2,
                events: vec![],
            })
            .collect();
        assert_eq!(
            read(&h.kernel, main, &q, feeds)
                .unwrap()
                .source_watermarks
                .len(),
            3
        );
        for bad in ["M", "worker", "group_chat", "detached"] {
            assert_eq!(
                read(
                    &h.kernel,
                    main,
                    &ReadProjectionV1Request {
                        logical_conversation_id: bad.into(),
                        ..q.clone()
                    },
                    vec![]
                ),
                Err(VNextError::PermissionDenied)
            )
        }
    }
    for (v, f, zh) in [
        (
            ProjectionStatus::Blocked,
            FinalizationState::Pending,
            "#58 执行结束，核对未通过",
        ),
        (
            ProjectionStatus::Passed,
            FinalizationState::Failed,
            "#58 已执行完成，主机器人收尾暂不可用",
        ),
    ] {
        assert_eq!(
            semantic(
                58,
                Some(ProjectionOutcome::Completed),
                v,
                f,
                TimelineState::None
            )
            .1
            .zh,
            zh
        )
    }
    println!(
        "projection seed=58 shared snapshot, ack folding, no_reply, forbidden surfaces verified"
    );
}
#[test]
fn vnext_projection_legacy_anchors() {
    use ArchiveRecordKind::*;
    for broken in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("candidate");
        let scope = ArchiveScope {
            workspace_id: "w".into(),
            bot_id: "bot".into(),
        };
        let reg = Registration {
            logical_conversation_id: uuid::Uuid::new_v4().to_string(),
            legacy_scope: None,
            scope: scope.clone(),
            chain: vec!["root".into()],
            siblings: ["a".into(), "b".into()].into(),
            threads: [("m".into(), "M".into())].into(),
        };
        let mut files = vec![];
        for (kind, c) in [
            (Root, "root"),
            (Sibling, "a"),
            (Sibling, "b"),
            (MatterThread, "M"),
        ] {
            let path = dir.path().join(c);
            let row = if broken && c == "a" {
                json!({"id":"bad"})
            } else {
                json!({"id":"shared","message_created_at_utc_ms":100,"original_ordinal":0,"text":c})
            };
            fs::write(&path, format!("{row}\n")).unwrap();
            files.push(SourceFile {
                ordinal_base: 0,
                scope: scope.clone(),
                bound_to: Some(scope.clone()),
                kind,
                conversation: c.into(),
                parent: None,
                physical_id: c.into(),
                path,
                generation: 1,
                legacy_key: if c == "M" { "m" } else { c }.into(),
                summary: "citation".into(),
                expected_digest: None,
            });
        }
        let src = SnapshotSource {
            database: None,
            registrations: vec![reg],
            files,
        };
        import_snapshot(
            &src,
            &root,
            &ImportOptions {
                max_segment_messages: 512,
                batch_budget: None,
                now_ms: 100,
            },
        )
        .unwrap();
        let mut k = Kernel::open_isolated(&root).unwrap();
        k.verify_and_mark(&src, 200).unwrap();
        let l = src.registrations[0].logical_conversation_id.clone();
        let main = projection::Main {
            workspace: "w",
            bot: "bot",
            logical: &l,
        };
        if broken {
            let snapshot = projection(&k, &l);
            assert!(snapshot.actions.iter().any(|a| a.kind == "quarantine"
                && !a.enabled
                && a.blocked_reason.as_deref() == Some("legacy_unknown")));
            let encoded = serde_json::to_string(&snapshot).unwrap();
            for forbidden in ["/", "\\", ".json", "input-queue", "workspace_id", "bot_id"] {
                assert!(!encoded.contains(forbidden), "{forbidden}");
            }
            continue;
        }
        let anchor =
            |s| projection::resolve_legacy_deep_link(&k, main, s, "shared", Some(0)).unwrap();
        assert!(matches!(
            anchor("a"),
            db::LegacyAnchorResolution::Resolved { .. }
        ));
        assert_ne!(anchor("a"), anchor("b"));
        let reader = open_read_only(&root.join("legacy_archive")).unwrap();
        for limit in [0, 201] {
            assert!(matches!(
                projection::read_archived_matter(&reader, main, "m", None, None, limit),
                Err(super::super::VNextError::Incompatible)
            ));
        }
        assert_eq!(
            projection::read_archived_matter(&reader, main, "m", None, None, 50)
                .unwrap()
                .messages[0]["text"],
            "M"
        );
    }
}

#[test]
fn vnext_projection_legacy_verdicts_and_invalid_envelopes() {
    use ProjectionStatus as S;
    let (_dir, mut k, l) = fixture("peer");
    let id = k.settle_run(op("settle"), R, evidence()).unwrap();
    for (i, (status, l1, l2, validity)) in [
        (
            S::Pending,
            GateState::Pending,
            None,
            ProjectionValidity::Missing,
        ),
        (
            S::Unknown,
            GateState::Pending,
            None,
            ProjectionValidity::Missing,
        ),
        (
            S::Blocked,
            GateState::Blocked,
            None,
            ProjectionValidity::Incomplete,
        ),
        (
            S::Passed,
            GateState::Passed,
            Some(ReviewState::Passed),
            ProjectionValidity::Valid,
        ),
        (
            S::Rejected,
            GateState::Passed,
            Some(ReviewState::Rejected),
            ProjectionValidity::Valid,
        ),
        (
            S::InfraUnavailable,
            GateState::Passed,
            Some(ReviewState::InfraUnavailable),
            ProjectionValidity::Valid,
        ),
        (
            S::Skipped,
            GateState::Passed,
            Some(ReviewState::Skipped),
            ProjectionValidity::Valid,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let version = snap(&k, &l).results[0].version;
        k.record_verification(
            op(&format!("history-{i}")),
            SETTLED,
            &id,
            version,
            json!(status).as_str().unwrap(),
            &json!({"legacy":"private"}),
        )
        .unwrap();
        let v = &projection(&k, &l).items[0].verification;
        assert_eq!(
            (v.status, v.l1, v.l2, v.delivery_validity),
            (status, l1, l2, validity)
        );
    }
    let main = projection::Main {
        workspace: "w",
        bot: "bot",
        logical: &l,
    };
    let request = ReadProjectionV1Request {
        workspace_id: "w".into(),
        bot_id: "bot".into(),
        logical_conversation_id: l.clone(),
        limit: 10,
        locale: "zh".into(),
        after_seq: None,
        cursor: None,
    };
    for (i,bad) in [
        json!({"status":"blocked","deliveryValidity":"incomplete","l1":"blocked","l2":"passed","reasonCodes":[]}),
        json!({"status":"pending","deliveryValidity":"missing","l1":"pending","l2":null,"reasonCodes":[]}),
        json!({"reasonCodes":[]}),json!({"deliveryValidity":"valid"}),json!({"l1":"blocked"})
    ].into_iter().enumerate(){
        let version=snap(&k,&l).results[0].version;
        k.record_verification(op(&format!("damaged-{i}")),SETTLED,&id,version,"blocked",&bad).unwrap();
        assert_eq!(projection::read(&k,main,&request,vec![]),Err(VNextError::Incompatible));
    }
}

#[test]
fn vnext_projection_legacy_finalization_never_exports_raw_diagnostics() {
    for (status, error) in [
        ("failed", json!({"stderr":"private","old":"secret"})),
        ("no_reply", json!({"subject":"ignored"})),
        ("failed", json!({"failureStage":"config"})),
    ] {
        let (_dir, mut k, l) = fixture("peer");
        let id = k.settle_run(op("settle"), R, evidence()).unwrap();
        let receipt = k
            .claim_finalization(op("claim"), SETTLED, &id, 1, 500)
            .unwrap();
        let [seq, generation, version] = serde_json::from_str(&receipt).unwrap();
        let damaged = error.get("failureStage").is_some();
        k.commit_finalization(
            op("finish"),
            SETTLED,
            &id,
            2,
            db::Lease {
                seq,
                generation,
                version,
                owner: F.owner,
            },
            &db::Conclusion {
                status,
                summary: None,
                error: Some(error),
                action: None,
            },
        )
        .unwrap();
        let p = projection::read(
            &k,
            projection::Main {
                workspace: "w",
                bot: "bot",
                logical: &l,
            },
            &ReadProjectionV1Request {
                workspace_id: "w".into(),
                bot_id: "bot".into(),
                logical_conversation_id: l.clone(),
                limit: 10,
                locale: "zh".into(),
                after_seq: None,
                cursor: None,
            },
            vec![],
        );
        if damaged {
            assert_eq!(p, Err(VNextError::Incompatible));
            continue;
        }
        let p = p.unwrap();
        let failure = &p.items[0].finalization.failure;
        if status == "failed" {
            assert_eq!(json!(failure)["causeCode"], "UNKNOWN");
            assert_eq!(json!(failure)["subject"]["mailSeq"], seq);
            assert!(!json!(p).to_string().contains("private"));
        } else {
            assert!(failure.is_none())
        }
    }
}

#[test]
fn finalization_routes_only_once_to_authorized_main_across_engines_and_outcomes() {
    for engine in ["peer", "codex", "claude_code", "acp"] {
        for outcome in ["completed", "cancelled", "failed"] {
            let (dir, k, l) = fixture(engine);
            let mut h = VNextHost {
                kernel: k,
                hook: (),
            };
            let facts = db::Evidence {
                outcome,
                ..evidence()
            };
            let result = h.settle(op("settled"), R, facts).unwrap();
            let ctx = claim(&mut h.kernel, &l, 100);
            let stale = Target {
                run: Run {
                    epoch: 0,
                    ..SETTLED
                },
                ..target()
            };
            assert!(
                h.finish(
                    op("stale"),
                    stale,
                    &ctx,
                    &Files,
                    Reply::Summary("wrong generation")
                )
                .is_err()
            );
            assert!(
                h.finish(op("blank"), target(), &ctx, &Files, Reply::Summary(" "))
                    .is_err()
            );
            assert!(h.flush(F, &l).unwrap().is_none());
            let reply = if outcome == "cancelled" {
                Reply::NoReply
            } else {
                Reply::Summary("signed conclusion")
            };
            h.finish(op("finish"), target(), &ctx, &Files, reply)
                .unwrap();
            assert!(
                h.finish(
                    op("duplicate"),
                    target(),
                    &ctx,
                    &Files,
                    Reply::Summary("second")
                )
                .is_err()
            );
            let anchor = h.flush(F, &l).unwrap();
            drop(h);
            let mut k = Kernel::open_isolated(dir.path()).unwrap();
            assert!(k.commit_next_timeline_item(F, &l).unwrap().is_none());
            assert_eq!(snap(&k, &l).results[0].result_id, result);
            assert!(
                k.read_conversation_window("w", "bot", "m", None, 20)
                    .is_err()
            );
            let page = k
                .read_conversation_window("w", "bot", &l, None, 20)
                .unwrap();
            if outcome == "cancelled" {
                assert!(anchor.is_none() && page.messages.is_empty());
            } else {
                assert_eq!(page.messages.len(), 1);
                let msg = &page.messages[0];
                assert_eq!(msg["id"], anchor.unwrap());
                assert_eq!(msg["entityId"], result);
                assert_eq!(msg["payload"]["summary"], "signed conclusion");
            }
        }
    }
}

#[test]
fn vnext_projection_preserves_matter_titles_real_statuses_and_omits_archived_non_retryable_failures()
 {
    let (dir, mut k, l) = fixture("peer");
    // Close active_run_id on the seeded matter and create a realistic mix of legacy/live matters.
    let db_path = dir.path().join("candidate.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        // Replace seeded matter #1 with a delivered historical matter having a real title.
        conn.execute(
            "UPDATE matters SET status='delivered', active_run_id=NULL, delivery_json=?, brief_json=? WHERE matter_id='m'",
            rusqlite::params![
                json!({"summary": "已完成交付", "deliveredAt": "2026-12-17T06:00:00Z"}).to_string(),
                json!({"title": "修复主聊消息上屏"}).to_string(),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO matter_view_meta(matter_id, title, read_cursor, revision) VALUES('m','修复主聊消息上屏',0,1)
             ON CONFLICT(matter_id) DO UPDATE SET title=excluded.title",
            [],
        )
        .unwrap();
        // Seed cancelled (#2), waiting (#3), pending (#4), needs_you (#5 with open gate), in_progress (#6).
        for (id, num, status, title, waiting_json) in [
            ("m-cancelled", 2_i64, "cancelled", "废弃旧脚本", None),
            (
                "m-waiting",
                3_i64,
                "waiting",
                "等待外部仓库合入",
                Some(r#"{"kind":"external"}"#),
            ),
            ("m-pending", 4_i64, "pending", "整理发布说明", None),
            ("m-gate", 5_i64, "in_progress", "审批生产发布", None),
            ("m-running", 6_i64, "in_progress", "执行端到端验证", None),
        ] {
            conn.execute(
                "INSERT INTO matters(
                    matter_id, scope, owner_bot_id, logical_conversation_id, number,
                    brief_revision, brief_json, status, delivery_contract,
                    changed_at, created_at, waiting_json
                 ) VALUES(?, 'w', 'bot', ?, ?, 1, ?, ?, 'code_patch', 100, 100, ?)",
                rusqlite::params![
                    id,
                    &l,
                    num,
                    json!({"title": title}).to_string(),
                    status,
                    waiting_json,
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO matter_view_meta(matter_id, title, read_cursor, revision)
                 VALUES(?, ?, 0, 1)",
                rusqlite::params![id, title],
            )
            .unwrap();
        }
        // Open decision gate on #5 so it projects as needs_you.
        conn.execute(
            "INSERT INTO decision_gates(
                gate_id, scope, matter_id, expected_matter_version, context_md,
                questions_json, status, created_at, updated_at, version
             ) VALUES('gate-5', 'w', 'm-gate', 1, '请确认是否发布', '[\"确认发布？\"]', 'open', '2026-12-17T06:00:00Z', '2026-12-17T06:00:00Z', 1)",
            [],
        )
        .unwrap();
        // Seed 3 historical archived non-retryable failed turn_attempts (created_at == updated_at -> 0 ms).
        for i in 1..=3 {
            conn.execute(
                "INSERT INTO turn_attempts(
                    attempt_id, logical_conversation_id, input_id, input_ref, attempt_kind,
                    idempotency_key, fingerprint, state, retryable,
                    failure_stage, failure_cause_code, user_safe_message,
                    version, created_at, updated_at
                 ) VALUES(?, ?, ?, ?, 'foreground', ?, ?, 'failed', 0, 'helper_lookup', 'HELPER_NOT_FOUND', '消息已保留', 1, 50, 50)",
                rusqlite::params![
                    format!("arch-fail-{i}"),
                    &l,
                    format!("legacy-in-{i}"),
                    format!("archive:queue:deadbeef:{i}"),
                    format!("arch-key-{i}"),
                    format!("arch-fp-{i}"),
                ],
            )
            .unwrap();
        }
        // Seed 1 live failed attempt (retryable = 1, non-archive input_ref) that MUST stay visible.
        conn.execute(
            "INSERT INTO turn_attempts(
                attempt_id, logical_conversation_id, input_id, input_ref, attempt_kind,
                idempotency_key, fingerprint, state, retryable,
                failure_stage, failure_cause_code, user_safe_message,
                version, created_at, updated_at
             ) VALUES('live-fail-1', ?, 'live-in-1', 'input-live-in-1', 'foreground', 'live-key-1', 'live-fp-1', 'failed', 1, 'model_call', 'MODEL_LOAD_FAILED', '模型暂时不可用', 1, 100, 1450)",
            rusqlite::params![&l],
        )
        .unwrap();
    }
    // Re-open kernel so it reads all seeded rows cleanly.
    drop(k);
    k = Kernel::open_isolated(dir.path()).unwrap();

    // Audit truth in SQLite keeps all 4 attempts (3 archived + 1 live).
    let raw_snap = snap(&k, &l);
    assert_eq!(raw_snap.attempts.len(), 4);

    // ProjectionV1 must reflect real Matter titles & statuses and omit archived non-retryable failures.
    let p = projection(&k, &l);
    let by_num = |n: u64| p.items.iter().find(|i| i.number == n).unwrap();

    assert_eq!(by_num(1).semantic_code, "delivered");
    assert_eq!(by_num(1).display.zh, "#1 修复主聊消息上屏 · 已交付");
    assert!(!by_num(1).display.zh.contains("任务进行中"));

    assert_eq!(by_num(2).semantic_code, "cancelled");
    assert_eq!(by_num(2).display.zh, "#2 废弃旧脚本 · 已取消");

    assert_eq!(by_num(3).semantic_code, "waiting");
    assert_eq!(by_num(3).display.zh, "#3 等待外部仓库合入 · 等待中");

    assert_eq!(by_num(4).semantic_code, "pending");
    assert_eq!(by_num(4).display.zh, "#4 整理发布说明 · 待处理");

    assert_eq!(by_num(5).semantic_code, "needs_you");
    assert_eq!(by_num(5).display.zh, "#5 审批生产发布 · 需要拍板");

    assert_eq!(by_num(6).semantic_code, "in_progress");
    assert_eq!(by_num(6).display.zh, "#6 执行端到端验证 · 任务进行中");

    // Only the live failed attempt appears in ProjectionV1.attempts; all 3 archive:queue:* rows are omitted.
    assert_eq!(p.attempts.len(), 1);
    assert_eq!(p.attempts[0].attempt_id, "live-fail-1");
    assert_eq!(p.attempts[0].input_id, "live-in-1");
    assert!(p.attempts[0].retryable);
    assert!(p.attempts[0].failure.is_some());
    assert!(!p.actions.iter().any(|a| a.action_id.contains("arch-fail-")));
}

#[test]
fn vnext_multi_segment_logical_timeline_reads_sealed_active_and_inflight_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let mut k = Kernel::open_isolated(dir.path()).unwrap();
    let l = k.initialize_workspace(F, 1_000_000, "bot").unwrap();
    let main = projection::Main {
        workspace: "w",
        bot: "bot",
        logical: &l,
    };

    // Round 1: enqueue, commit, answer, commit, then seal & rotate into segment 1.
    k.enqueue_input(op("in-1"), &l, "u1", "第一段历史消息")
        .unwrap();
    assert!(k.commit_next_timeline_item(F, &l).unwrap().is_some());
    let c1 = k
        .claim_next_due_input(op("claim-1"), &l, 900_000)
        .unwrap()
        .unwrap();
    k.transition_attempt(
        op("run-1"),
        &c1.attempt_id,
        c1.version,
        db::Transition::Running("mt-1"),
    )
    .unwrap();
    let c1_running = db::ClaimedTurnAttempt {
        version: c1.version + 1,
        ..c1
    };
    k.commit_turn_answer(op("ans-1"), "bot", &l, &c1_running, "第一段历史回复")
        .unwrap();
    assert!(k.commit_next_timeline_item(F, &l).unwrap().is_some());
    k.seal_and_rotate_segment(F, &l).unwrap();

    // Round 2: enqueue in the new active segment, verify immediate visibility in
    // `conversation::interactions` pendingInputs while queued, preparing, AND running
    // even before commit_next_timeline_item flushes the input outbox!
    k.enqueue_input(op("in-2"), &l, "u2", "滴滴滴 还活着吗")
        .unwrap();
    let read_interactions = |k: &Kernel, opts: crate::ReadConversationOptions| {
        let mut quiet = peer_store::QuietWindow::default();
        super::super::conversation::interactions(dir.path(), k, main, &opts, &mut quiet)
    };
    let page_queued = read_interactions(&k, crate::ReadConversationOptions::default());
    assert_eq!(page_queued["logicalConversationId"], l);
    assert_eq!(page_queued["pendingInputs"].as_array().unwrap().len(), 1);
    assert_eq!(page_queued["pendingInputs"][0]["text"], "滴滴滴 还活着吗");

    let c2 = k
        .claim_next_due_input(op("claim-2"), &l, 900_000)
        .unwrap()
        .unwrap();
    let page_preparing = read_interactions(&k, crate::ReadConversationOptions::default());
    assert_eq!(page_preparing["pendingInputs"].as_array().unwrap().len(), 1);
    assert_eq!(page_preparing["pendingInputs"][0]["inputId"], "u2");

    k.transition_attempt(
        op("run-2"),
        &c2.attempt_id,
        c2.version,
        db::Transition::Running("mt-2"),
    )
    .unwrap();
    let page_running = read_interactions(&k, crate::ReadConversationOptions::default());
    assert_eq!(page_running["pendingInputs"].as_array().unwrap().len(), 1);
    assert_eq!(page_running["pendingInputs"][0]["inputId"], "u2");

    // Verify unchanged response also returns authoritative logicalConversationId.
    let sv = page_running["sourceVersion"].as_str().unwrap().to_owned();
    let unchanged = read_interactions(
        &k,
        crate::ReadConversationOptions {
            source_version: Some(sv),
            ..Default::default()
        },
    );
    assert_eq!(unchanged["status"], "unchanged");
    assert_eq!(unchanged["logicalConversationId"], l);
    assert_eq!(unchanged["conversationId"], l);

    // Flush input + answer into active segment, then read tail + backward cross-segment page.
    assert!(k.commit_next_timeline_item(F, &l).unwrap().is_some());
    let c2_running = db::ClaimedTurnAttempt {
        version: c2.version + 1,
        ..c2
    };
    k.commit_turn_answer(op("ans-2"), "bot", &l, &c2_running, "在的在的！")
        .unwrap();
    assert!(k.commit_next_timeline_item(F, &l).unwrap().is_some());

    // Tail page of limit 2 via conversation::interactions returns active segment messages,
    // and backward paging via nextCursor crosses cleanly from active segment (1) into sealed segment (0).
    let tail = read_interactions(
        &k,
        crate::ReadConversationOptions {
            limit: Some(2),
            ..Default::default()
        },
    );
    assert!(tail["pendingInputs"].as_array().unwrap().is_empty());
    let tail_msgs = tail["messages"].as_array().unwrap();
    assert_eq!(tail_msgs.len(), 2);
    assert_eq!(tail_msgs[0]["content"], "滴滴滴 还活着吗");
    assert_eq!(tail_msgs[1]["content"], "在的在的！");
    assert_eq!(tail["hasMore"], true);
    let next_cursor = tail["nextCursor"].as_str().unwrap().to_owned();

    let older = read_interactions(
        &k,
        crate::ReadConversationOptions {
            before: Some(next_cursor),
            limit: Some(2),
            ..Default::default()
        },
    );
    let older_msgs = older["messages"].as_array().unwrap();
    assert_eq!(older_msgs.len(), 2);
    assert_eq!(older_msgs[0]["content"], "第一段历史消息");
    assert_eq!(older_msgs[1]["content"], "第一段历史回复");

    // Round 3: an input that fails immediately (e.g. MODEL_LOAD_FAILED) BEFORE its outbox
    // row is committed to the public segment must remain echoed in `pendingInputs` so the
    // user bubble and in-place FailureCard never vanish; once flushed, it moves cleanly
    // into `messages` with zero duplication and `pendingInputs` clears.
    k.enqueue_input(op("in-3"), &l, "u3", "立即失败的输入")
        .unwrap();
    let c3 = k
        .claim_next_due_input(op("claim-3"), &l, 900_000)
        .unwrap()
        .unwrap();
    let failure = FailureFacts::new(FailureStage::ModelLoad, CauseCode::ModelLoadFailed)
        .bind(
            FailureSubjectV1::Attempt {
                attempt_id: c3.attempt_id.clone(),
            },
            None,
            true,
            true,
        )
        .unwrap();
    k.transition_attempt(
        op("fail-3"),
        &c3.attempt_id,
        c3.version,
        db::Transition::Failed(&failure),
    )
    .unwrap();
    let page_failed_unflushed = read_interactions(&k, crate::ReadConversationOptions::default());
    assert_eq!(
        page_failed_unflushed["pendingInputs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(page_failed_unflushed["pendingInputs"][0]["inputId"], "u3");
    assert_eq!(
        page_failed_unflushed["pendingInputs"][0]["text"],
        "立即失败的输入"
    );

    // Flush the input outbox row (and failure card row): `u3` moves into `messages` and
    // `pendingInputs` empties cleanly.
    while k.commit_next_timeline_item(F, &l).unwrap().is_some() {}
    let page_failed_flushed = read_interactions(&k, crate::ReadConversationOptions::default());
    assert!(
        page_failed_flushed["pendingInputs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let flushed_msgs = page_failed_flushed["messages"].as_array().unwrap();
    let u3_count = flushed_msgs
        .iter()
        .filter(|m| m["kind"] == "user_input" && m["content"] == "立即失败的输入")
        .count();
    assert_eq!(u3_count, 1);

    // Round 4: an `effect_unknown` attempt whose input outbox row is still unflushed also
    // stays visible in `pendingInputs` until committed.
    k.enqueue_input(op("in-4"), &l, "u4", "结果待核验的输入")
        .unwrap();
    let c4 = k
        .claim_next_due_input(op("claim-4"), &l, 900_000)
        .unwrap()
        .unwrap();
    k.transition_attempt(
        op("run-4"),
        &c4.attempt_id,
        c4.version,
        db::Transition::Running("mt-4"),
    )
    .unwrap();
    k.transition_attempt(
        op("unknown-4"),
        &c4.attempt_id,
        c4.version + 1,
        db::Transition::EffectUnknown,
    )
    .unwrap();
    let page_unknown_unflushed = read_interactions(&k, crate::ReadConversationOptions::default());
    assert_eq!(
        page_unknown_unflushed["pendingInputs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(page_unknown_unflushed["pendingInputs"][0]["inputId"], "u4");
    while k.commit_next_timeline_item(F, &l).unwrap().is_some() {}
    let page_unknown_flushed = read_interactions(&k, crate::ReadConversationOptions::default());
    assert!(
        page_unknown_flushed["pendingInputs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        page_unknown_flushed["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["kind"] == "user_input" && m["content"] == "结果待核验的输入")
            .count(),
        1
    );
}

#[test]
fn conversation_projection_skips_internal_notices_and_empty_answered_gate_shells() {
    use rusqlite::params;
    use serde_json::Value;
    use sha2::{Digest, Sha256};

    let dir = tempfile::tempdir().unwrap();
    let mut k = Kernel::open_isolated(dir.path()).unwrap();
    let l = k.initialize_workspace(F, 1_000_000, "bot").unwrap();
    let main = projection::Main {
        workspace: "w",
        bot: "bot",
        logical: &l,
    };

    // 1) Enqueue a real user input followed by a real assistant answer.
    k.enqueue_input(op("in-1"), &l, "u1", "看看 #58 的情况")
        .unwrap();
    let c1 = k
        .claim_next_due_input(op("claim-1"), &l, 900_000)
        .unwrap()
        .unwrap();
    k.transition_attempt(
        op("run-1"),
        &c1.attempt_id,
        c1.version,
        db::Transition::Running("mt-1"),
    )
    .unwrap();
    let answer_body = json!({"text":"好的，我现在去查一下。","replyTo":[c1.input_ref],"attemptId":c1.attempt_id,"createdAt":"2026-12-17T08:00:01Z"});
    while k.commit_next_timeline_item(F, &l).unwrap().is_some() {}

    // 2) Inject persisted timeline_outbox rows covering all 6 internal notice/cancelled/answered-gate
    // shapes (including Round 57 seq 17482 `activity/notice` for `matter_orphaned_in_progress`),
    // plus a valid `delivery/card` without `cardId` and a `gate/question` row.
    let db_path = dir.path().join("candidate.sqlite");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let mut next_seq: i64 = conn
        .query_row(
            "SELECT next_seq FROM logical_conversations WHERE logical_conversation_id=?",
            [&l],
            |r| r.get(0),
        )
        .unwrap();
    let mut insert_outbox = |entity_kind: &str, entity_id: &str, purpose: &str, payload: Value| {
        let raw = payload.to_string();
        let digest = format!("{:x}", Sha256::digest(raw.as_bytes()));
        let msg_id = format!("msg-{entity_kind}-{entity_id}-{next_seq}");
        conn.execute(
            "INSERT INTO timeline_outbox(deterministic_message_id,entity_kind,entity_id,purpose,target_logical_conversation_id,seq,payload_json,payload_digest,state,next_due_at)
             VALUES(?,?,?,?,?,?,?,?,'pending',0)",
            params![msg_id, entity_kind, entity_id, purpose, l, next_seq, raw, digest],
        )
        .unwrap();
        next_seq += 1;
    };

    insert_outbox(
        "activity",
        "act-17482",
        "notice",
        json!({
            "matterId": "m-58",
            "activityId": "act-17482",
            "notice": {"reason": "matter_orphaned_in_progress", "epoch": 1, "firedRevision": 18}
        }),
    );
    insert_outbox(
        "activity",
        "act-timeout",
        "notice",
        json!({
            "text": "verifier_timeout",
            "matterId": "m-58",
            "createdAt": "2026-12-17T08:00:00.500Z",
            "payload": {"error": "verifier_timeout"}
        }),
    );
    insert_outbox(
        "reservation",
        "run-res",
        "notice",
        json!({"kind": "reservation_ended", "matterId": "m-58", "runId": "run-res", "outcome": "cancelled", "receipt": "r-1"}),
    );
    insert_outbox(
        "wait",
        "wait-1",
        "notice",
        json!({"waitId": "w-1", "version": 1, "status": "fired", "matterId": "m-58", "kind": "timer"}),
    );
    insert_outbox(
        "execution_unknown",
        "run-unk",
        "notice",
        json!({"kind": "outcome_unknown", "matterId": "m-58", "runId": "run-unk", "transition": "outcome_unknown"}),
    );
    insert_outbox(
        "preparation",
        "prep-1",
        "cancelled",
        json!({"matterId": "m-58", "sessionId": "s-1", "reason": "cancelled"}),
    );
    insert_outbox(
        "gate",
        "gate-answered",
        "answered/v2",
        json!({"gateId": "gate-answered", "matterId": "m-58", "version": 2, "createdAt": "2026-12-17T08:00:00.700Z", "kind": "decision_answered"}),
    );
    insert_outbox(
        "delivery",
        "deliv-1",
        "card",
        json!({"matterId": "m-58", "activityId": "deliv-1", "kind": "delivery", "card": {"trust": "verified"}, "createdAt": "2026-12-17T08:00:00.800Z"}),
    );
    insert_outbox(
        "gate",
        "gate-open",
        "question",
        json!({"gateId": "gate-open", "matterId": "m-58", "questions": [], "createdAt": "2026-12-17T08:00:00.900Z", "kind": "decision_asked"}),
    );
    insert_outbox("attempt", &c1.attempt_id, "answer", answer_body);
    conn.execute(
        "UPDATE logical_conversations SET next_seq=? WHERE logical_conversation_id=?",
        params![next_seq, l],
    )
    .unwrap();
    drop(conn);

    while k.commit_next_timeline_item(F, &l).unwrap().is_some() {}

    // 3) Both `conversation::window` and `conversation::interactions` must succeed
    // and never emit empty `content: ""` cardless `system_card` shells.
    let opts = crate::ReadConversationOptions {
        limit: Some(50),
        ..Default::default()
    };
    let mut quiet_w = peer_store::QuietWindow::default();
    let win = super::super::conversation::window(&k, main, &opts, &mut quiet_w);
    assert_eq!(win["ok"], true, "{win}");

    let mut quiet_i = peer_store::QuietWindow::default();
    let inter = super::super::conversation::interactions(dir.path(), &k, main, &opts, &mut quiet_i);
    assert_eq!(inter["ok"], true, "{inter}");

    for (label, page) in [("window", &win), ("interactions", &inter)] {
        let msgs = page["messages"].as_array().unwrap();
        assert_eq!(
            msgs.len(),
            4,
            "{label} should contain only user_input, delivery card, open gate card, and agent_reply: {msgs:?}"
        );
        for msg in msgs {
            if msg["kind"] == "system_card" {
                let has_text = msg["content"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty());
                let has_valid_card = msg["cards"].as_array().is_some_and(|cards| {
                    !cards.is_empty()
                        && cards
                            .iter()
                            .all(|c| c["cardId"].as_str().is_some_and(|id| !id.is_empty()))
                });
                assert!(
                    has_text || has_valid_card,
                    "{label} emitted empty system_card shell: {msg}"
                );
            }
        }
        assert!(
            msgs.iter().any(|m| m["kind"] == "system_card"
                && m["cards"][0]["kind"] == "matter_delivery"
                && m["cards"][0]["cardId"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())),
            "{label} missing delivery card with cardId: {msgs:?}"
        );
        assert!(
            msgs.iter().any(|m| m["kind"] == "system_card"
                && m["cards"][0]["kind"] == "decision_gate"
                && m["cards"][0]["actions"][0]["payload"]["gateId"] == "gate-open"),
            "{label} missing open gate/question card: {msgs:?}"
        );
    }

    // 4) Unknown future entity/purpose still returns Decoded::Unsupported (UPGRADE_REQUIRED).
    assert!(matches!(
        super::super::conversation::decode(
            "w",
            json!({"id":"future-1","conversation":l,"entityKind":"future_kind","entityId":"x","purpose":"v99","payload":{}})
        ),
        super::super::conversation::Decoded::Unsupported
    ));
}

#[test]
fn vnext_projection_surfaces_worktree_fact_reasons_from_verification_v2() {
    let (_dir, mut k, l) = fixture("peer");
    let id = k.settle_run(op("settle"), R, evidence()).unwrap();
    for (idx, (code, expected_zh, expected_en)) in [
        (
            "dirty_worktree",
            "#1 工作树有未提交改动",
            "#1 Worktree has uncommitted changes",
        ),
        (
            "no_code_changes",
            "#1 本次未产生代码提交",
            "#1 No code commit created",
        ),
        (
            "invalid_or_dirty_commit",
            "#1 提交记录异常或工作树未清理",
            "#1 Invalid commit or dirty worktree",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let version = snap(&k, &l).results[0].version;
        k.record_verification(
            op(&format!("gate-fact-{idx}")),
            SETTLED,
            &id,
            version,
            "blocked",
            &json!({
                "revision": format!("rev-{idx}"),
                "execution_status": "completed",
                "delivery_validity": "valid",
                "deterministic_gate": {"state": "blocked", "codes": [code]},
                "semantic_verification": null
            }),
        )
        .unwrap();
        let projected = projection(&k, &l);
        assert_eq!(projected.items[0].verification.l1, GateState::Blocked);
        assert_eq!(projected.items[0].verification.l2, None);
        assert_eq!(projected.items[0].verification.reason_codes, vec![code]);
        assert_eq!(projected.items[0].display.zh, expected_zh);
        assert_eq!(projected.items[0].display.en, expected_en);
    }
}

#[test]
fn settled_reader_without_exit_receipt_keeps_the_interruption_and_explains_what_to_check() {
    use peer_protocol::projection::{
        FinalizationState, MatterPresentationPhase as Phase, ProjectionOutcome as O,
        ProjectionStatus as V,
    };
    use projection::{MatterPresentationInput, build_matter_presentation};

    let mut input = MatterPresentationInput {
        is_read_only: true,
        execution_outcome: Some(O::Interrupted),
        verification_status: V::Skipped,
        finalization_status: FinalizationState::NoReply,
        failure_code: Some("worker_exit_unconfirmed".into()),
        ..Default::default()
    };
    let shown = build_matter_presentation(&input);
    assert_eq!(shown.phase, Phase::Failed);
    assert_eq!(shown.badge_label.zh, "执行中断");
    let detail = shown.detail_line.unwrap();
    assert!(detail.zh.contains("子线程和过程记录"));
    assert!(detail.en.contains("unconfirmed"));
    // Never project an old reason over a later outcome or a write run.
    for (outcome, read_only, status) in [
        (O::Completed, true, "delivered"),
        (O::Cancelled, true, "cancelled"),
        (O::Failed, true, "in_progress"),
        (O::Interrupted, false, "in_progress"),
    ] {
        input.execution_outcome = Some(outcome);
        input.is_read_only = read_only;
        input.matter_status = status.into();
        let after = build_matter_presentation(&input);
        assert!(!after.detail_line.is_some_and(|d| d.zh == detail.zh));
    }
}

#[test]
fn adr164_wave_b_presentation_all_key_states_and_duration_invariants() {
    use peer_protocol::projection::{
        AttentionFlag, ExecutionEvidenceFact, FinalizationState, GateState,
        MatterPresentationPhase as Phase, MatterPresentationTone as Tone,
        PresentationActionKind as Kind, ProjectionOutcome as O, ProjectionStatus as V,
        ProjectionValidity, TimelineState as T, WorktreeDiffStat, WorktreeFacts,
    };
    use projection::{MatterPresentationInput, build_matter_presentation};

    let base_done = || MatterPresentationInput {
        matter_id: "m-58".into(),
        number: 58,
        matter_status: "delivered".into(),
        execution_outcome: Some(O::Completed),
        verification_status: V::Passed,
        delivery_validity: ProjectionValidity::Valid,
        l1_gate: GateState::Passed,
        finalization_status: FinalizationState::Completed,
        timeline_status: T::Acked,
        started_at_ms: Some(1_000),
        ended_at_ms: Some(6_500),
        ..Default::default()
    };

    // 1a. General in_place 0-commit done -> Good, "已完成", no merge_worktree, real positive duration.
    let in_place = build_matter_presentation(&base_done());
    assert_eq!(in_place.phase, Phase::Done);
    assert_eq!(in_place.tone, Tone::Good);
    assert_eq!(in_place.badge_label.zh, "已完成");
    assert_eq!(in_place.duration_ms, Some(5_500));
    assert!(
        !in_place
            .actions
            .iter()
            .any(|a| a.kind == Kind::MergeWorktree)
    );

    // 1b. Hosted git_worktree 0-commit clean -> Neutral, "已汇报 · 无新增提交", no merge_worktree.
    let zero_commit = build_matter_presentation(&MatterPresentationInput {
        is_git_worktree: true,
        worktree_facts: Some(WorktreeFacts {
            base_commit: "aaa".into(),
            head_commit: "aaa".into(),
            ahead_commits: 0,
            dirty_count: 0,
            untracked_count: 0,
            unfinished_git_op: None,
            changed_files: vec![],
            diff_stat: WorktreeDiffStat::default(),
        }),
        ..base_done()
    });
    assert_eq!(zero_commit.phase, Phase::Done);
    assert_eq!(zero_commit.tone, Tone::Neutral);
    assert_eq!(zero_commit.badge_label.zh, "已汇报 · 无新增提交");
    assert_eq!(
        zero_commit.detail_line.as_ref().map(|d| d.zh.as_str()),
        Some("工作树无新增提交")
    );
    assert!(
        !zero_commit
            .actions
            .iter()
            .any(|a| a.kind == Kind::MergeWorktree)
    );

    // 2. Hosted worktree dirty uncommitted changes -> NeedsUser, Warn, disabled merge + 3 recovery actions.
    let dirty = build_matter_presentation(&MatterPresentationInput {
        is_git_worktree: true,
        worktree_facts: Some(WorktreeFacts {
            base_commit: "aaa".into(),
            head_commit: "aaa".into(),
            ahead_commits: 0,
            dirty_count: 1,
            untracked_count: 1,
            unfinished_git_op: None,
            changed_files: vec!["src/main.rs".into(), "notes.md".into()],
            diff_stat: WorktreeDiffStat::default(),
        }),
        ..base_done()
    });
    assert_eq!(dirty.phase, Phase::NeedsUser);
    assert_eq!(dirty.tone, Tone::Warn);
    assert_eq!(dirty.badge_label.zh, "有未提交改动");
    assert!(
        dirty
            .detail_line
            .as_ref()
            .unwrap()
            .zh
            .contains("2 处未提交改动")
    );
    assert!(
        dirty
            .attention_flags
            .contains(&AttentionFlag::UncommittedWorktreeChanges)
    );
    assert!(
        dirty
            .actions
            .iter()
            .any(|a| a.kind == Kind::InspectDirtyWorktree && a.enabled)
    );
    assert!(
        dirty
            .actions
            .iter()
            .any(|a| a.kind == Kind::AskWorkerCommit && a.enabled)
    );
    assert!(
        dirty
            .actions
            .iter()
            .any(|a| a.kind == Kind::DiscardWorktree && a.enabled)
    );
    let merge = dirty
        .actions
        .iter()
        .find(|a| a.kind == Kind::MergeWorktree)
        .unwrap();
    assert!(!merge.enabled);
    assert!(merge.blocked_reason.is_some());

    // 3. Partial execution with denials -> Done, Warn, "部分已执行", NO auto full rerun.
    let partial = build_matter_presentation(&MatterPresentationInput {
        evidence_facts: Some(ExecutionEvidenceFact {
            evidence_captured: true,
            tool_call_count: 4,
            failed_tool_count: 0,
            denied_tool_count: 1,
            touched_path_count: 3,
            ..Default::default()
        }),
        ..base_done()
    });
    assert_eq!(partial.phase, Phase::Done);
    assert_eq!(partial.tone, Tone::Warn);
    assert_eq!(partial.badge_label.zh, "部分已执行");
    assert_eq!(
        partial.detail_line.as_ref().unwrap().zh,
        "已执行 3 项，1 项审批被拒"
    );
    assert!(
        partial
            .attention_flags
            .contains(&AttentionFlag::PartialExecutionWithDenials)
    );
    assert!(!partial.actions.iter().any(|a| a.kind == Kind::RerunMatter));

    // 4. Writable task with zero tool execution -> Done, Warn, zero_tool_execution.
    let zero_tools = build_matter_presentation(&MatterPresentationInput {
        attention_flags: vec![AttentionFlag::ZeroToolExecution],
        ..base_done()
    });
    assert_eq!(zero_tools.phase, Phase::Done);
    assert_eq!(zero_tools.tone, Tone::Warn);
    assert_eq!(zero_tools.badge_label.zh, "已完成 · 未观测到工具执行");
    assert!(
        zero_tools
            .attention_flags
            .contains(&AttentionFlag::ZeroToolExecution)
    );

    // 4b. r45: Cancelled Matter with historical effect_unknown run archives cleanly while preserving evidence.
    let cancelled_unknown = build_matter_presentation(&MatterPresentationInput {
        matter_id: "m-76".into(),
        number: 76,
        matter_status: "cancelled".into(),
        run_state: Some("effect_unknown".into()),
        execution_outcome: Some(O::Unknown),
        finalization_status: FinalizationState::Unknown,
        timeline_status: T::Unknown,
        mailbox_unknown: true,
        evidence_facts: Some(ExecutionEvidenceFact {
            evidence_captured: true,
            tool_call_count: 126,
            ..Default::default()
        }),
        ..Default::default()
    });
    assert_eq!(cancelled_unknown.phase, Phase::Cancelled);
    assert_eq!(cancelled_unknown.tone, Tone::Neutral);
    assert_eq!(cancelled_unknown.badge_label.zh, "已取消");
    assert_eq!(
        cancelled_unknown.detail_line.as_ref().unwrap().zh,
        "已保留崩溃前 126 条历史记录"
    );

    // 5. Effect unknown with pre-crash tool records -> EffectUnknown, Warn, "待对账", reconcile action.
    let unknown = build_matter_presentation(&MatterPresentationInput {
        matter_id: "m-59".into(),
        number: 59,
        run_state: Some("effect_unknown".into()),
        execution_outcome: Some(O::Unknown),
        evidence_facts: Some(ExecutionEvidenceFact {
            evidence_captured: true,
            tool_call_count: 4,
            ..Default::default()
        }),
        started_at_ms: Some(1_000),
        ended_at_ms: Some(1_000), // 0ms delta must yield None, NEVER Some(0)
        ..Default::default()
    });
    assert_eq!(unknown.phase, Phase::EffectUnknown);
    assert_eq!(unknown.tone, Tone::Warn);
    assert_eq!(unknown.badge_label.zh, "待对账");
    assert!(
        unknown
            .detail_line
            .as_ref()
            .unwrap()
            .zh
            .contains("4 条命令记录")
    );
    assert_eq!(unknown.duration_ms, None);
    assert!(
        unknown
            .actions
            .iter()
            .any(|a| a.kind == Kind::ReconcileUnknown)
    );

    // 6. L3 error stub / execution failed -> Failed, Danger, "执行失败".
    let failed = build_matter_presentation(&MatterPresentationInput {
        delivery_validity: ProjectionValidity::ErrorStubRejected,
        failure_code: Some("http_429_rate_limit".into()),
        ..base_done()
    });
    assert_eq!(failed.phase, Phase::Failed);
    assert_eq!(failed.tone, Tone::Danger);
    assert_eq!(failed.badge_label.zh, "执行失败");
    assert!(failed.detail_line.as_ref().unwrap().zh.contains("429"));

    // 7. RestrictedLocal permission denial -> NeedsUser, Warn, open_permissions action.
    let restricted = build_matter_presentation(&MatterPresentationInput {
        matter_id: "m-60".into(),
        number: 60,
        failure_code: Some("write_not_authorized".into()),
        ..Default::default()
    });
    assert_eq!(restricted.phase, Phase::NeedsUser);
    assert_eq!(restricted.tone, Tone::Warn);
    assert!(
        restricted
            .actions
            .iter()
            .any(|a| a.kind == Kind::OpenPermissions)
    );

    // 8. Legacy v9 verification_failed compatibility (no_code_changes / other).
    let legacy_zero = build_matter_presentation(&MatterPresentationInput {
        verification_status: V::Blocked,
        reason_codes: vec!["no_code_changes".into()],
        ..base_done()
    });
    assert_eq!(legacy_zero.phase, Phase::Done);
    assert_eq!(legacy_zero.tone, Tone::Neutral);
    assert_eq!(legacy_zero.badge_label.zh, "已完成 · 无新增提交");

    let legacy_other = build_matter_presentation(&MatterPresentationInput {
        verification_status: V::Blocked,
        reason_codes: vec!["commit_mismatch".into()],
        ..base_done()
    });
    assert_eq!(legacy_other.phase, Phase::Failed);
    assert_eq!(legacy_other.tone, Tone::Warn);
    assert_eq!(legacy_other.badge_label.zh, "历史核验未通过");
    assert!(
        legacy_other
            .actions
            .iter()
            .any(|a| a.kind == Kind::CloseMatter)
    );
    assert!(
        legacy_other
            .actions
            .iter()
            .any(|a| a.kind == Kind::RerunMatter)
    );
}

#[test]
fn adr164_wave_b_cross_read_endpoint_parity_and_stale_attempt_filter() {
    use crate::matter::{Brief, DetailPage, ListPage, MatterService};
    let dir = tempfile::tempdir().unwrap();
    let svc = MatterService::fixture(dir.path(), "w");
    let bot_id = crate::BotProfileStore::new(dir.path())
        .read("w")
        .unwrap()
        .registration_id
        .unwrap();
    let brief: Brief = serde_json::from_value(json!({
        "title": "Check worktree zero commit parity",
        "goal": "Ensure single presentation across all read APIs",
        "doneMeans": "Verified"
    }))
    .unwrap();
    let created = svc.create_user("w", "op-create", brief).unwrap();
    let matter_id = created.receipt["matterId"].as_str().unwrap().to_owned();
    let now = chrono::Utc::now().timestamp_millis();
    let store = peer_store::matter::MatterStore::new(dir.path()).with_registration(|home, w| {
        crate::BotProfileStore::new(home)
            .read(w)
            .filter(|p| p.is_active() && p.workspace_id == w)
            .and_then(|p| p.registration_id)
    });
    store
        .write("w", |tx| {
            tx.link_run(
                &matter_id,
                "session-r-parity",
                1,
                &json!({
                    "sessionId": "session-r-parity",
                    "followUpEpoch": 1,
                    "role": "worker",
                    "executionMode": "write",
                    "isolation": "worktree",
                    "state": "queued",
                    "briefRevision": 1,
                    "deliveryContract": "code_patch",
                    "runtimeIdentity": "peer",
                    "permissionVersion": 1,
                    "artifacts": {"spec.md": digest(format!("sentinel-{matter_id}"))}
                }),
            )
        })
        .unwrap();
    let lease = store
        .acquire_worker_run_lease("w", &matter_id, "session-r-parity", 1, now)
        .unwrap();
    let mut k = Kernel::open_live(dir.path()).unwrap();
    let w_state = k.workspace_writer_state("w").unwrap().unwrap();
    let fence = db::Fence {
        workspace: "w",
        owner: &w_state.owner,
        generation: w_state.generation,
        now,
    };
    let logical_id = k.register_bot("w", &bot_id).unwrap();
    let run = db::Run {
        matter: &matter_id,
        run: &lease.run_id,
        epoch: 1,
        version: 2,
    };
    let settled = db::Run { version: 3, ..run };
    let id = k
        .settle_run(
            db::Operation {
                fence,
                key: "settle-r-parity",
            },
            run,
            db::Evidence {
                report_digest: "report",
                commit: None,
                evidence_refs: vec!["proof".into()],
                outcome: "completed",
                lease_token: lease.fencing_token,
            },
        )
        .unwrap();
    let snap_now = k
        .read_bot_projection_snapshot("w", &bot_id, &logical_id, None, 512)
        .unwrap();
    let ver = snap_now.results[0].version;
    k.record_verification(
        db::Operation {
            fence,
            key: "verify-r-parity",
        },
        settled,
        &id,
        ver,
        "passed",
        &json!({
            "revision": "rev-1",
            "execution_status": "completed",
            "delivery_validity": "valid",
            "deterministic_gate": {"state": "passed", "codes": []},
            "semantic_verification": {"state": "skipped", "reason": "not_required"},
            "evidenceFacts": {
                "evidenceCaptured": true,
                "toolCallCount": 3,
                "failedToolCount": 0,
                "deniedToolCount": 0,
                "touchedPathCount": 0,
                "commandSamples": []
            },
            "worktreeFacts": {
                "baseCommit": "abc1234",
                "headCommit": "abc1234",
                "aheadCommits": 0,
                "dirtyCount": 0,
                "untrackedCount": 0,
                "unfinishedGitOp": null,
                "changedFiles": [],
                "diffStat": {"files": 0, "insertions": 0, "deletions": 0}
            },
            "attentionFlags": []
        }),
    )
    .unwrap();
    let r_row = &k
        .read_bot_projection_snapshot("w", &bot_id, &logical_id, None, 512)
        .unwrap()
        .results[0];
    let claim_fence = db::Fence {
        now: now + 100,
        ..fence
    };
    let claim = k
        .claim_finalization(
            db::Operation {
                key: "claim-200",
                fence: claim_fence,
            },
            settled,
            &r_row.result_id,
            r_row.version,
            now + 600,
        )
        .unwrap();
    let [seq, generation, version]: [i64; 3] = serde_json::from_str(&claim).unwrap();
    let r_ver = k
        .read_bot_projection_snapshot("w", &bot_id, &logical_id, None, 512)
        .unwrap()
        .results[0]
        .version;
    k.commit_finalization(
        db::Operation {
            fence: claim_fence,
            key: "finish-r-parity",
        },
        settled,
        &r_row.result_id,
        r_ver,
        db::Lease {
            owner: claim_fence.owner,
            seq,
            generation,
            version,
        },
        &db::Conclusion {
            status: "completed",
            summary: Some("报告已完成"),
            error: None,
            action: None,
        },
    )
    .unwrap();
    let _msg = k
        .commit_next_timeline_item(claim_fence, &logical_id)
        .unwrap()
        .unwrap();
    drop(k);

    // Seed an older non-retryable failed attempt overtaken by a newer user attempt.
    let db_path = dir.path().join(peer_store::matter::MATTER_DATABASE);
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO turn_attempts(
                attempt_id, logical_conversation_id, input_id, input_ref, attempt_kind,
                idempotency_key, fingerprint, state, retryable,
                failure_stage, failure_cause_code, user_safe_message,
                version, created_at, updated_at
             ) VALUES('stale-fail', ?, 'in-old', 'input-in-old', 'foreground', 'k-old', 'fp-old', 'failed', 0, 'model_load', 'MODEL_LOAD_FAILED', '模型加载失败', 1, 100, 100)",
            rusqlite::params![&logical_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO turn_attempts(
                attempt_id, logical_conversation_id, input_id, input_ref, attempt_kind,
                idempotency_key, fingerprint, state, retryable,
                version, created_at, updated_at
             ) VALUES('newer-ok', ?, 'in-new', 'input-in-new', 'foreground', 'k-new', 'fp-new', 'answered', 0, 1, 500, 900)",
            rusqlite::params![&logical_id],
        )
        .unwrap();
    }

    let k = Kernel::open_live(dir.path()).unwrap();
    let proj = projection::read(
        &k,
        projection::Main {
            workspace: "w",
            bot: &bot_id,
            logical: &logical_id,
        },
        &ReadProjectionV1Request {
            workspace_id: "w".into(),
            bot_id: bot_id.clone(),
            logical_conversation_id: logical_id.clone(),
            limit: 512,
            after_seq: None,
            cursor: None,
            locale: "zh".into(),
        },
        vec![],
    )
    .unwrap();
    // 1. Acked Matter must NOT appear in rail.
    assert!(
        proj.rail.is_empty(),
        "acked Matter leaked into rail: {:?}",
        proj.rail
    );
    // 2. Stale non-retryable failed attempt overtaken by newer input must be filtered out.
    assert!(
        proj.attempts.iter().all(|a| a.attempt_id != "stale-fail"),
        "stale non-retryable attempt leaked: {:?}",
        proj.attempts
    );
    // 3. No fake 0 ms duration in attempts.
    for a in &proj.attempts {
        assert_ne!(a.duration_ms, Some(0));
        if let Some(f) = &a.failure {
            assert_ne!(f.duration_ms(), Some(0));
        }
    }
    // 4. Same MatterPresentationV1 from read_projection_v1, MatterService::list, and MatterService::get!
    drop(k);
    let list = svc.list("w", &ListPage::default()).unwrap();
    let detail = svc.get("w", &matter_id, &DetailPage::default()).unwrap();
    let from_projection = serde_json::to_value(
        &proj
            .items
            .iter()
            .find(|item| item.matter_id == matter_id)
            .unwrap()
            .presentation,
    )
    .unwrap();
    let from_detail = detail["matter"]["presentation"].clone();
    let from_list = ["needsYou", "active", "delivered", "cancelled"]
        .into_iter()
        .flat_map(|g| list[g].as_array().into_iter().flatten())
        .find(|row| row["matterId"] == matter_id)
        .unwrap()["presentation"]
        .clone();
    assert_eq!(from_projection, from_detail);
    assert_eq!(from_projection, from_list);
    assert_eq!(from_projection["phase"], "done");
    assert_eq!(from_projection["tone"], "neutral");
    assert_eq!(from_projection["badgeLabel"]["zh"], "已汇报 · 无新增提交");
}

#[test]
fn item578_honest_unstarted_state_and_no_stale_duration_on_queued_or_pending() {
    use peer_protocol::projection::{
        MatterPresentationPhase as Phase, MatterPresentationTone as Tone,
        PresentationActionKind as Kind,
    };
    use projection::{MatterPresentationInput, build_matter_presentation};

    let stale_15h55m_ms: i64 = (15 * 60 + 55) * 60 * 1000;

    // 1. Zero-Run pending draft -> Phase::Queued, honest "未启动"/"Not started", duration_ms=None, CloseMatter available.
    let zero_run = build_matter_presentation(&MatterPresentationInput {
        matter_id: "m-draft".into(),
        number: 55,
        matter_status: "pending".into(),
        run_state: None,
        ..Default::default()
    });
    assert_eq!(zero_run.phase, Phase::Queued);
    assert_eq!(zero_run.tone, Tone::Neutral);
    assert_eq!(zero_run.badge_label.zh, "未启动");
    assert_eq!(zero_run.badge_label.en, "Not started");
    assert_eq!(zero_run.duration_ms, None);
    assert!(
        zero_run
            .actions
            .iter()
            .any(|a| a.kind == Kind::CloseMatter && a.enabled && a.label.zh == "核对并关闭")
    );

    // 2. Migrated legacy pending matter with an old settled run (15h 55m) and no matter_results ->
    //    honest "未启动", legacy detail_line, duration_ms=None (never 15h 55m!), CloseMatter available.
    let legacy_pending = build_matter_presentation(&MatterPresentationInput {
        matter_id: "m-legacy-30".into(),
        number: 30,
        matter_status: "pending".into(),
        run_state: Some("settled".into()),
        legacy_compat: true,
        started_at_ms: Some(1_700_000_000_000),
        ended_at_ms: Some(1_700_000_000_000 + stale_15h55m_ms),
        ..Default::default()
    });
    assert_eq!(legacy_pending.phase, Phase::Queued);
    assert_eq!(legacy_pending.tone, Tone::Neutral);
    assert_eq!(legacy_pending.badge_label.zh, "未启动");
    assert_eq!(legacy_pending.badge_label.en, "Not started");
    assert_eq!(legacy_pending.duration_ms, None);
    assert!(
        legacy_pending
            .detail_line
            .as_ref()
            .is_some_and(|d| d.zh.contains("历史未关闭任务"))
    );
    assert!(
        legacy_pending
            .actions
            .iter()
            .any(|a| a.kind == Kind::CloseMatter && a.enabled && a.label.zh == "核对并关闭")
    );

    // 3. Genuinely queued/reserved run -> "排队中"/"Queued", no stale duration.
    for state in ["reserved", "queued"] {
        let queued = build_matter_presentation(&MatterPresentationInput {
            matter_id: format!("m-{state}"),
            number: 61,
            matter_status: "in_progress".into(),
            run_state: Some(state.into()),
            started_at_ms: Some(1_700_000_000_000),
            ended_at_ms: Some(1_700_000_000_000 + stale_15h55m_ms),
            ..Default::default()
        });
        assert_eq!(queued.phase, Phase::Queued, "{state}");
        assert_eq!(queued.badge_label.zh, "排队中", "{state}");
        assert_eq!(queued.badge_label.en, "Queued", "{state}");
        assert_eq!(queued.detail_line, None, "{state}");
        assert_eq!(queued.duration_ms, None, "{state}");
    }
}

#[test]
fn projection_explains_only_matching_effort_rejections_and_keeps_the_diagnostic() {
    for (status, param, empty, expected) in [
        (400, "reasoning.effort", true, CauseCode::ModelMismatch),
        (400, "reasoning.summary", true, CauseCode::Unknown),
        (429, "reasoning.effort", true, CauseCode::Unknown),
        (400, "reasoning.effort", false, CauseCode::Unknown),
    ] {
        let (_dir, mut k, l) = fixture("peer");
        use peer_protocol::runtime_harness::{
            LockedConversationRuntime, RuntimeBinding, RuntimeKind,
        };
        let admission = db::InputAdmission {
            memory_epoch: None,
            memory_admission: serde_json::Value::Null,
            bot: "bot".into(),
            generation: 0,
            policy_revision: 7,
            provider_digest: "provider".into(),
            binding: RuntimeBinding::default(),
            locked: LockedConversationRuntime {
                kind: RuntimeKind::Peer,
                instance_id: "original".into(),
                manifest_id: "peer".into(),
                account_scope_fingerprint: "old-account".into(),
                locked_at: "2026-01-01T00:00:00.000Z".into(),
                handoff_origin: None,
            },
        };
        k.enqueue_admitted_input(op("i"), &l, "user", "question", None, Some(&admission))
            .unwrap();
        let a = k
            .claim_next_due_input(op("c"), &l, 900_000)
            .unwrap()
            .unwrap();
        k.transition_attempt(
            op("r"),
            &a.attempt_id,
            a.version,
            db::Transition::Running("mt"),
        )
        .unwrap();
        let exec = db::ForegroundExecution {
            fence: F,
            bot: "bot",
            logical: &l,
            generation: 0,
            attempt: &a.attempt_id,
            turn: "mt",
            lease_generation: a.lease_generation,
        };
        k.record_foreground_transport(
            exec,
            &json!({
                "kind":"execution_progress","id":"provider-failure-mt","turnId":"mt",
                "summary":"private message",
                "diagnostic":{"errorCode":"model_http_rejected","httpStatus":status,
                "providerCode":"invalid_request_error","providerParam":param}
            }),
        )
        .unwrap();
        let rounds = if empty {
            json!([])
        } else {
            json!([{"calls":[{}]}])
        };
        k.record_foreground_execution(
            exec,
            &json!({
                "id":"mt","turnId":"mt","role":"assistant","kind":"agent_turn","content":"",
                "rounds":rounds,"meta":{"modelRejected":true}
            }),
            &[],
        )
        .unwrap();
        let failure = FailureFacts::new(FailureStage::ModelLoad, CauseCode::Unknown)
            .bind(
                FailureSubjectV1::Attempt {
                    attempt_id: a.attempt_id.clone(),
                },
                None,
                true,
                true,
            )
            .unwrap();
        k.transition_attempt(
            op("fail"),
            &a.attempt_id,
            a.version + 1,
            db::Transition::Failed(&failure),
        )
        .unwrap();
        let p = projection(&k, &l);
        let row = p
            .attempts
            .iter()
            .find(|r| r.attempt_id == a.attempt_id)
            .unwrap();
        let f = row.failure.as_ref().unwrap().fields();
        assert_eq!(f.diagnostic_id, failure.fields().diagnostic_id);
        assert_eq!(f.cause_code, expected);
        if expected == CauseCode::ModelMismatch {
            assert!(!row.retryable && !f.retryable && row.action_ids.is_empty());
            assert!(p.actions.iter().all(|a| a.kind != "retry_attempt"));
        }
        assert!(
            !serde_json::to_string(&p)
                .unwrap()
                .contains("private message")
        );
        assert_eq!(
            snap(&k, &l).attempts[0].failure_cause_code.as_deref(),
            Some("UNKNOWN")
        );
    }
}
