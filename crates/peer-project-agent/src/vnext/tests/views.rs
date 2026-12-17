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
        let msg = h.flush(F, &l).unwrap().unwrap();
        let p = super::projection(&h.kernel, &l);
        assert_eq!(foreground(&p, &[]), ["receipt"]);
        assert_eq!(p.rail[0].folded_into_message_id.as_ref(), Some(&msg));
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
