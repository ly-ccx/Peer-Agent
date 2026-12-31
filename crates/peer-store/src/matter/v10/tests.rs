use super::super::{MIGRATIONS, MatterStore, tests::document};
use super::*;
use peer_protocol::projection::{CauseCode, FailureFacts, FailureStage, FailureSubjectV1};
use std::{fs, io::Write};
const F: Fence = Fence {
    workspace: "w",
    owner: "host",
    generation: 1,
    now: 100,
};
const R: Run = Run {
    matter: "m",
    run: "r",
    epoch: 0,
    version: 1,
};
fn op(key: &str) -> Operation<'_> {
    Operation { key, fence: F }
}
fn count(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}
fn fixture() -> Result<(tempfile::TempDir, MatterKernelV10, String)> {
    let dir = tempfile::tempdir()?;
    let mut k = MatterKernelV10::open_isolated(dir.path())?;
    let l = k.initialize_workspace(F, 10000, "bot")?;
    k.initialize_run(
        op("create"),
        &l,
        R,
        "s",
        &json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree"}),
        10000,
    )?;
    Ok((dir, k, l))
}
fn evidence(report: &str) -> Evidence<'_> {
    Evidence {
        report_digest: report,
        commit: None,
        evidence_refs: vec!["proof".into()],
        outcome: "completed",
        lease_token: 1,
    }
}
#[test]
fn v10_schema_and_upgrade() -> Result<()> {
    for v in 1..=9 {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("old");
        let db = Connection::open(&source)?;
        db.execute_batch("PRAGMA journal_mode=WAL;")?;
        for (n, sql) in [
            (1, include_str!("../schema.sql")),
            (2, include_str!("../dossier.sql")),
            (3, include_str!("../collaboration_bus.sql")),
            (4, "ALTER TABLE matter_run_leases ADD COLUMN follow_up_epoch INTEGER NOT NULL DEFAULT 0;"),
        ]
        .into_iter()
        .chain(MIGRATIONS.into_iter().flatten())
        {
            if v >= n {
                db.execute_batch(sql)?
            }
        }
        db.pragma_update(None, "user_version", v)?;
        let mut doc = document("title");
        doc["activeRunId"] = json!("s");
        db.execute(
            "INSERT INTO matters(matter_id,scope,number,document) VALUES('m','w',1,?)",
            [doc.to_string()],
        )?;
        db.execute_batch("INSERT INTO matter_numbers VALUES('w',1); INSERT INTO matter_session_owners VALUES('w','s','m'); INSERT INTO matter_runs(matter_id,scope,session_id,follow_up_epoch,document) VALUES('m','w','s',0,'{\"role\":\"worker\",\"executionMode\":\"write\",\"state\":\"running\"}');")?;
        if v == 9 {
            for (number, name, mode) in [
                (2, "explicit", "write"),
                (3, "report", "read_only_research"),
                (4, "review", "read_only_review"),
            ] {
                let mut legacy = document(name);
                legacy["activeRunId"] = json!(name);
                if name == "explicit" {
                    legacy["deliveryContract"] = json!("conditional_fix")
                }
                db.execute(
                    "INSERT INTO matters(matter_id,scope,number,document) VALUES(?,'w',?,?)",
                    params![name, number, legacy.to_string()],
                )?;
                db.execute(
                    "INSERT INTO matter_session_owners VALUES('w',?1,?1)",
                    [name],
                )?;
                db.execute("INSERT INTO matter_runs(matter_id,scope,session_id,follow_up_epoch,document) VALUES(?1,'w',?1,0,?2)",
                    params![name,json!({"role":"worker","executionMode":mode,"state":"running"}).to_string()])?;
            }
            db.execute_batch(r#"UPDATE matter_numbers SET last_number=4;
            INSERT INTO matter_contracts VALUES('w','review','{"deliveryContract":"conditional_fix"}','digest');
            INSERT INTO matter_activities VALUES('legacy','m',1,'created','host','','{}','old','1970-01-01T00:00:00.099Z',NULL);
            UPDATE matters SET activity_seq=1 WHERE matter_id='m';"#)?;
        }
        upgrade_v9_to_v10_candidate(Some(&source), &dir.path().join("candidate.sqlite"))?;
        assert_eq!(count(&db, "PRAGMA user_version"), i64::from(v));
        let k = MatterKernelV10::open_isolated(dir.path())?;
        assert_eq!(count(&k.db, "SELECT count(*) FROM matters JOIN matter_runs ON active_run_id=run_id JOIN matter_numbers
          USING(scope)"), if v==9{4}else{1});
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM pragma_table_list WHERE name IN ('foreground_execution_records','foreground_execution_state','bus_quiet_sources','foreground_artifacts') AND strict=1"
            ),
            4
        );
        assert_eq!(count(&k.db, "SELECT count(*) FROM frozen_review_pairs"), 0);
        assert_eq!(
            count(&k.db, "SELECT count(*) FROM authorized_run_slots"),
            if v == 9 { 4 } else { 1 }
        );
        if v == 9 {
            for (name, matter, run) in [
                ("m", "code_patch", "code_patch"),
                ("report", "research_report", "research_report"),
                ("explicit", "conditional_fix", "conditional_fix"),
                ("review", "research_report", "conditional_fix"),
            ] {
                assert!(k.db.prepare("SELECT 1 FROM matters m JOIN matter_runs r USING(matter_id) WHERE m.matter_id=? AND m.delivery_contract=? AND r.delivery_contract=?")?.exists(params![name,matter,run])?);
            }
            k.db.execute_batch(
                "UPDATE workspace_writer SET owner='host',mode='active',lease_until=1000",
            )?;
            let mut k2 = MatterKernelV10::open_isolated(dir.path())?;
            k2.write_tx(op("new"), "audit", Some("m"), (), |_| Ok("ref".into()))?;
            let times =
                k.db.prepare("SELECT created_at FROM matter_activities ORDER BY created_at")?
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(
                times,
                ["1970-01-01T00:00:00.099Z", "1970-01-01T00:00:00.100Z"]
            );
            assert_eq!(
                time::OffsetDateTime::parse(
                    &times[1],
                    &time::format_description::well_known::Rfc3339
                )
                .unwrap()
                .unix_timestamp_nanos(),
                100_000_000
            );
        }
        k.db.execute_batch("UPDATE schema_migrations SET checksum='wrong'")?;
        assert!(matches!(
            MatterKernelV10::open_isolated(dir.path()),
            Err(Error::Corrupt)
        ));
    }
    let d = tempfile::tempdir()?;
    let db = MatterStore::new(d.path()).connect(true).unwrap().unwrap();
    assert_eq!(count(&db, "PRAGMA user_version"), 9);
    let source = d.path().join(super::super::MATTER_DATABASE);
    db.execute_batch("DROP TABLE matter_memory_refs")?;
    let dest = d.path().join("candidate.sqlite");
    assert!(upgrade_v9_to_v10_candidate(Some(&source), &dest).is_err());
    db.execute_batch("PRAGMA user_version=12")?;
    assert!(matches!(
        upgrade_v9_to_v10_candidate(Some(&source), &dest),
        Err(Error::Version(12))
    ));
    assert!(!dest.exists());
    // Also verify open_live & open_live_readonly reject future schema version 12.
    let v12_dir = tempfile::tempdir()?;
    let k11 = MatterKernelV10::open_live(v12_dir.path())?;
    assert_eq!(count(&k11.db, "PRAGMA user_version"), 11);
    assert_eq!(
        count(
            &k11.db,
            "SELECT COUNT(*) FROM schema_migrations WHERE version IN (10,11)"
        ),
        2
    );
    drop(k11);
    let ro11 = MatterKernelV10::open_live_readonly(v12_dir.path())?;
    assert_eq!(count(&ro11.db, "PRAGMA user_version"), 11);
    drop(ro11);
    let live_path = v12_dir.path().join(super::super::MATTER_DATABASE);
    Connection::open(&live_path)?.execute_batch("PRAGMA user_version=12")?;
    assert!(matches!(
        MatterKernelV10::open_live(v12_dir.path()),
        Err(Error::Version(12))
    ));
    assert!(matches!(
        MatterKernelV10::open_live_readonly(v12_dir.path()),
        Err(Error::Version(12))
    ));
    fs::write(&dest, b"damaged sqlite header")?;
    assert!(MatterKernelV10::open_isolated(d.path()).is_err());
    assert_eq!(fs::read(&dest)?, b"damaged sqlite header");
    Ok(())
}
#[test]
fn v10_maintenance_authorizer_r01() -> Result<()> {
    let (dir, mut k, _) = fixture()?;
    let result = k.settle_run(op("s"), R, evidence("a"))?;
    assert_eq!(k.settle_run(op("again"), R, evidence("a"))?, result);
    assert!(matches!(
        k.settle_run(op("different"), R, evidence("b")),
        Err(Error::EvidenceConflict)
    ));
    let mut mw = MaintenanceWriter::open_isolated(dir.path())?;
    for i in 0..100 {
        mw.update_run_resource("r", i, "cleaned", "auto_gc", &json!({"auto_gc":true}))?;
        mw.update_matter_view_meta("m", i, "title", i)?;
    }
    assert_eq!(
        count(&k.db, "SELECT resource_revision FROM run_resources"),
        100
    );
    assert_eq!(count(&k.db, "SELECT revision FROM matter_view_meta"), 100);
    assert_eq!(
        k.db.query_row("SELECT result_id FROM matter_results", [], |row| row
            .get::<_, String>(0))?,
        result
    );
    for name in [
        "matters",
        "historical_session_claims",
        "bus_quiet_sources",
        "review_leases",
        "matter_runs",
        "matter_results",
        "turn_attempts",
        "worker_mailbox",
        "decision_gates",
        "matter_activities",
        "timeline_outbox",
    ] {
        for sql in [
            format!("DELETE FROM {name}"),
            format!("INSERT INTO {name} DEFAULT VALUES"),
            format!("UPDATE {name} SET rowid=1"),
        ] {
            assert_eq!(
                mw.0.execute_batch(&sql).unwrap_err().sqlite_error_code(),
                Some(rusqlite::ErrorCode::AuthorizationForStatementDenied)
            );
        }
    }
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_results WHERE version=1 AND review_revision=1"
        ),
        1
    );
    assert_eq!(
        count(&k.db, "SELECT count(*) FROM worker_mailbox WHERE version=1"),
        1
    );
    assert_eq!(count(&k.db, "SELECT count(*) FROM timeline_outbox"), 0);
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_activities WHERE kind='run_settled'"
        ),
        1
    );
    Ok(())
}

const LEASE: Lease = Lease {
    seq: 1,
    owner: "host",
    generation: 1,
    version: 2,
};
#[test]
fn v10_constraints_and_triggers() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    let result = k.settle_run(op("settle"), R, evidence("a"))?;
    let r = Run { version: 2, ..R };
    k.record_verification(op("v"), r, &result, 1, "passed", &json!({"proof":"ref"}))?;
    k.claim_finalization(op("claim"), r, &result, 2, 500)?;
    let c = Conclusion {
        status: "completed",
        summary: Some("done"),
        error: None,
        action: None,
    };
    assert!(
        k.commit_finalization(op("wrong"), r, &result, 2, LEASE, &c)
            .is_err()
    );
    let anchor = k.commit_finalization(op("finish"), r, &result, 3, LEASE, &c)?;
    assert_eq!(k.commit_next_timeline_item(F, &l)?, Some(anchor.clone()));
    assert_ne!(k.amend(op("amend"), "m", &result, 5, "more")?, anchor);
    k.commit_next_timeline_item(F, &l)?;
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_results WHERE timeline_delivery_status='acked' AND
      timeline_message_id=finalization_reply_message_id AND execution_outcome='completed'"
        ),
        1
    );
    k.enqueue_input(op("input"), &l, "i", "hi")?;
    for sql in [
        "UPDATE matter_results SET ended_at=99",
        "DELETE FROM matter_results",
        "REPLACE INTO matter_results SELECT * FROM matter_results",
        "REPLACE INTO matter_runs SELECT * FROM matter_runs",
        "UPDATE matter_runs SET contract_json='[]'",
        "UPDATE matters SET active_run_id='wrong'",
        "INSERT INTO conversation_segments SELECT
          logical_conversation_id,1,'other',NULL,'manifest',2,NULL,NULL,1,'active' FROM
          logical_conversations",
        "INSERT INTO worker_mailbox(matter_id,run_id,epoch,seq,kind,idempotency_key,fingerprint,state,next_due_at,payload_json,created_at) VALUES('m','r',0,2,'settled','other','a','pending',0,'{}',0)",
        "UPDATE worker_mailbox SET reply_to_seq=seq",
        "UPDATE turn_attempts SET state='effect_unknown',retryable=1",
        "UPDATE turn_attempts SET state='failed'",
        "INSERT INTO turn_attempts(attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,created_at,updated_at)
        SELECT 'dup',logical_conversation_id,input_id,input_ref,'dup','x','queued',0,0 FROM turn_attempts",
        "UPDATE matter_contracts SET contract='{}'",
    ] {
        assert!(k.db.execute_batch(sql).is_err(), "{sql}");
    }
    assert!(k.enqueue_input(op("second"), &l, "i", "hi").is_err());
    Ok(())
}
#[test]
fn v10_cas_fencing_and_idempotency() -> Result<()> {
    let (dir, mut k, _) = fixture()?;
    assert_eq!(
        k.post_notice(op("n"), R, &json!(1))?,
        k.post_notice(op("n"), R, &json!(1))?
    );
    assert!(matches!(
        k.post_notice(op("n"), R, &json!(2)),
        Err(Error::OperationConflict)
    ));
    for fence in [
        Fence { generation: 0, ..F },
        Fence { now: 10000, ..F },
        Fence {
            owner: "stale",
            ..F
        },
    ] {
        assert!(matches!(
            k.post_notice(Operation { fence, key: "n" }, R, &json!(1)),
            Err(Error::Fenced)
        ));
    }
    let mut other = MatterKernelV10::open_isolated(dir.path())?;
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|s| {
        let writer = s.spawn(|| {
            barrier.wait();
            other.post_question(op("q"), R, 1, &json!("q"))
        });
        barrier.wait();
        let second = k.post_question(op("q2"), R, 1, &json!("q"));
        assert_ne!(writer.join().unwrap().is_ok(), second.is_ok());
    });
    assert_eq!(
        count(&k.db, "SELECT projection_seq FROM workspace_writer"),
        3
    );
    k.db.execute_batch("UPDATE workspace_writer SET owner='host-1'")?;
    let first = Operation {
        key: "k",
        fence: Fence {
            owner: "host-1",
            ..F
        },
    };
    let receipt = k.post_notice(first, Run { version: 2, ..R }, &json!("same"))?;
    k.db.execute_batch("UPDATE workspace_writer SET owner='host-2',generation=2")?;
    let second = Operation {
        key: "k",
        fence: Fence {
            owner: "host-2",
            generation: 2,
            ..F
        },
    };
    assert_eq!(
        receipt,
        k.post_notice(second, Run { version: 2, ..R }, &json!("same"))?
    );
    assert!(matches!(
        k.post_notice(second, Run { version: 2, ..R }, &json!("different")),
        Err(Error::OperationConflict)
    ));
    assert!(matches!(
        k.post_notice(first, Run { version: 2, ..R }, &json!("same")),
        Err(Error::Fenced)
    ));
    Ok(())
}
#[test]
fn v10_worker_mailbox_and_circuit_breaker() -> Result<()> {
    let (dir, mut k, _) = fixture()?;
    k.post_question(op("question"), R, 1, &json!("q"))?;
    let r = Run { version: 2, ..R };
    assert_eq!(k.claim_due_mail(op("lease"), r, 110)?, "[1,1,2]");
    let later = |key| Operation {
        fence: Fence { now: 120, ..F },
        key,
    };
    k.reclaim_expired_mail_leases(later("expire"), r)?;
    assert_eq!(k.claim_due_mail(later("again"), r, 200)?, "[1,3,4]");
    let lease = Lease {
        generation: 3,
        version: 4,
        ..LEASE
    };
    for (run, bad) in [
        (r, LEASE),
        (Run { epoch: 1, ..r }, lease),
        (r, Lease { seq: 2, ..lease }),
    ] {
        assert!(k.post_answer(later("bad"), run, bad, &json!("a")).is_err());
    }
    k.post_answer(later("answer"), r, lease, &json!("a"))?;
    assert!(k.post_answer(later("dup"), r, lease, &json!("a")).is_err());
    assert!(k.db.execute_batch("INSERT INTO worker_mailbox(matter_id,run_id,epoch,seq,kind,reply_to_seq,idempotency_key,fingerprint,state,next_due_at,payload_json,created_at) VALUES('m','r',0,3,'answer',1,'dup','x','pending',1,'{}',0)").is_err());
    k.post_notice(op("n"), r, &json!("n"))?;
    k.evaluate_and_record_autonomous_retry(op("stale"), r, 2, Retry::HandoffRun, false, true)?;
    for i in 0..3 {
        assert_eq!(
            k.evaluate_and_record_autonomous_retry(
                op(&format!("r{i}")),
                r,
                i + 2,
                Retry::RevisionRequest,
                false,
                false
            )?,
            "allowed"
        )
    }
    drop(k);
    let mut k = MatterKernelV10::open_isolated(dir.path())?;
    let blocked =
        k.evaluate_and_record_autonomous_retry(op("block"), r, 5, Retry::HandoffRun, true, false)?;
    assert_ne!(blocked, "allowed");
    assert_eq!(
        blocked,
        k.evaluate_and_record_autonomous_retry(op("block2"), r, 5, Retry::HandoffRun, true, false)?
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE kind='escalation'"
        ),
        1
    );
    assert!(
        k.reset_retry_budget_on_owner_action(op("fake"), r, 5, "owner")
            .is_err()
    );
    k.db.execute_batch("INSERT INTO matter_events(matter_id,seq,event_id,kind,author_role,author_id,body,created_at)
      VALUES('m',1,'owner','owner_reply','owner','owner','go','1')")?;
    k.reset_retry_budget_on_owner_action(op("reset"), r, 5, "owner")?;
    for i in 0..6 {
        assert_eq!(
            k.evaluate_and_record_autonomous_retry(
                op(&format!("p{i}")),
                r,
                i + 6,
                Retry::HandoffRun,
                true,
                false
            )?,
            "allowed"
        )
    }
    assert_ne!(
        k.evaluate_and_record_autonomous_retry(op("stop"), r, 12, Retry::HandoffRun, true, false)?,
        "allowed"
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM decision_gates WHERE status='open'"
        ),
        1
    );
    Ok(())
}

#[test]
fn v10_turn_attempts_lifecycle() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    let fail = |id: &str| {
        FailureFacts::new(FailureStage::ModelLoad, CauseCode::ModelLoadFailed)
            .bind(
                FailureSubjectV1::Attempt {
                    attempt_id: id.into(),
                },
                None,
                true,
                false,
            )
            .unwrap()
    };
    let a = k.enqueue_admitted_input(op("a"), &l, "i", "hi", None, Some(&test_admission()))?;
    assert!(
        k.transition_attempt(op("early"), &a, 1, Transition::Running("bad"))
            .is_err()
    );
    k.transition_attempt(op("f"), &a, 1, Transition::Failed(&fail(&a)))?;
    let b = k.retry_attempt(op("b"), &a, 2)?;
    assert!(k.retry_attempt(op("dbl"), &a, 2).is_err());
    k.transition_attempt(op("p"), &b, 1, Transition::Preparing)?;
    k.transition_attempt(op("f2"), &b, 2, Transition::Failed(&fail(&b)))?;
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM turn_attempts WHERE state='failed' AND superseded_by_attempt_id IS NULL"
        ),
        2
    );
    let c = k.retry_attempt(op("c"), &b, 3)?;
    k.transition_attempt(op("p2"), &c, 1, Transition::Preparing)?;
    k.transition_attempt(op("run"), &c, 2, Transition::Running("native"))?;
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM turn_attempts WHERE superseded_by_attempt_id IS NOT NULL"
        ),
        1
    );
    k.transition_attempt(op("unknown"), &c, 3, Transition::EffectUnknown)?;
    assert!(k.retry_attempt(op("blind"), &c, 4).is_err());
    assert!(
        k.transition_attempt(op("blind2"), &c, 4, Transition::Cancelled)
            .is_err()
    );
    k.reconcile_effect_unknown(
        op("proof"),
        &c,
        4,
        Transition::Failed(&fail(&c)),
        Reconciliation {
            operation_ref: &op("c").scoped(),
            evidence_ref: "receipt",
            effect_confirmed: false,
        },
    )?;
    // The reconciled attempt has a model turn. A general retry cannot
    // replace the desktop proof of a stopped command (ADR 177).
    assert!(matches!(k.retry_attempt(op("d"), &c, 5), Err(Error::Fenced)));
    assert_eq!(count(&k.db, "SELECT count(*) FROM turn_attempts"), 3);
    let fresh = k.enqueue_admitted_input(op("fresh"), &l, "j", "new", None, Some(&test_admission()))?;
    k.transition_attempt(op("before-start"), &fresh, 1, Transition::Failed(&fail(&fresh)))?;
    let d = k.retry_attempt(op("eligible"), &fresh, 2)?;
    k.transition_attempt(op("cancel"), &d, 1, Transition::Cancelled)?;
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM turn_attempts WHERE superseded_by_attempt_id IS NOT NULL"
        ),
        2
    );
    Ok(())
}
#[test]
fn v10_timeline_outbox_crash_and_halfline() -> Result<()> {
    let (dir, mut k, l) = fixture()?;
    let message = deterministic_message_id(
        "w",
        "bot",
        &l,
        "input",
        &hash(json!([l, "i"]).to_string().as_bytes()),
        "input",
    );
    k.enqueue_input(op("a"), &l, "i", "hi")?;
    assert!(matches!(k.append(F, &l, true), Err(Error::Unknown)));
    drop(k);
    let mut k = MatterKernelV10::open_isolated(dir.path())?;
    assert_eq!(k.commit_next_timeline_item(F, &l)?, Some(message.clone()));
    let base = dir.path().join(hash(l.as_bytes()));
    let file = base.join("0.jsonl");
    assert_eq!(fs::read_to_string(&file)?.lines().count(), 1);
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM turn_attempts a JOIN message_index i ON i.message_id=a.input_ref WHERE a.timeline_message_id IS NULL"
        ),
        1
    );
    fs::OpenOptions::new()
        .append(true)
        .open(&file)?
        .write_all(b"{truncated")?;
    k.enqueue_input(op("b"), &l, "j", "again")?;
    k.commit_next_timeline_item(F, &l)?;
    assert_eq!(fs::read_to_string(&file)?.lines().count(), 2);
    assert!(
        fs::read_dir(&base)?
            .flatten()
            .any(|f| f.path().extension().is_some_and(|e| e == "partial"))
    );
    k.seal_and_rotate_segment(F, &l)?;
    // Lose the entire index and the SQLite ack, but retain the sealed physical alias.
    k.db.execute_batch(
        "DELETE FROM message_index;
        UPDATE conversation_segments SET legacy_conversation_id='alias' WHERE state='sealed';
        UPDATE timeline_outbox SET state='pending' WHERE seq=1",
    )?;
    assert_eq!(k.commit_next_timeline_item(F, &l)?, Some(message.clone()));
    assert_eq!(count(&k.db, "SELECT count(*) FROM message_index"), 2);
    assert!(!base.join("1.jsonl").exists());
    assert_eq!(
        message,
        deterministic_message_id(
            "w",
            "bot",
            &l,
            "input",
            &hash(json!([l, "i"]).to_string().as_bytes()),
            "input"
        )
    );
    k.enqueue_input(op("c"), &l, "k", "third")?;
    assert!(matches!(k.append(F, &l, true), Err(Error::Unknown)));
    let file = base.join("1.jsonl");
    let bytes = fs::read_to_string(&file)?;
    fs::write(&file, bytes.replace("third", "other"))?;
    assert!(matches!(
        k.commit_next_timeline_item(F, &l),
        Err(Error::DigestConflict)
    ));
    assert!(matches!(
        k.commit_next_timeline_item(F, &l),
        Err(Error::DeadLetter)
    ));
    let key: String = k.db.query_row(
        "SELECT deterministic_message_id FROM timeline_outbox WHERE state='dead_letter'",
        [],
        |row| row.get(0),
    )?;
    fs::write(&file, &bytes)?;
    k.replay_dead_letter(op("restore"), &key, 2)?;
    assert_eq!(
        k.commit_next_timeline_item(Fence { now: 500, ..F }, &l)?,
        Some(key)
    );
    assert_eq!(fs::read_to_string(file)?, bytes);
    Ok(())
}
#[test]
fn v10_workspace_erasure_unknown_guard() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    k.enqueue_input(op("a"), &l, "i", "hi")?;
    k.commit_next_timeline_item(F, &l)?;
    k.settle_run(op("s"), R, evidence("a"))?;
    assert!(k.settle_run(op("conflict"), R, evidence("b")).is_err());
    assert!(matches!(k.erase_workspace(F, false), Err(Error::Unknown)));
    assert_eq!(count(&k.db, "SELECT count(*) FROM matter_results"), 1);
    k.erase_workspace(F, true)?;
    assert!(!k.root.join(hash(l.as_bytes())).exists());
    for table in [
        "workspace_writer",
        "matter_runs",
        "matter_results",
        "legacy_map",
        "turn_attempts",
        "message_index",
        "timeline_outbox",
    ] {
        assert_eq!(count(&k.db, &format!("SELECT count(*) FROM {table}")), 0);
    }
    upgrade::validate_full(&k.db)
}

fn finalization_sequence(failures: i64, status: &str) -> Result<()> {
    let (_dir, mut k, _) = fixture()?;
    let result = k.settle_run(op("settle"), R, evidence("a"))?;
    let run = Run { version: 2, ..R };
    let mut version = 1;
    let mut fence = F;
    for round in 0..=failures {
        let claim_key = format!("claim{round}");
        let receipt = k.claim_finalization(
            Operation {
                key: &claim_key,
                fence,
            },
            run,
            &result,
            version,
            fence.now + 500,
        )?;
        let [seq, generation, mail_version]: [i64; 3] = serde_json::from_str(&receipt)?;
        let lease = Lease {
            seq,
            generation,
            version: mail_version,
            owner: fence.owner,
        };
        version += 1;
        let done = round == failures;
        let conclusion = Conclusion {
            status: if done { "completed" } else { status },
            summary: done.then_some("done"),
            error: (!done).then(|| json!({"code":"MODEL_UNAVAILABLE"})),
            action: (!done).then(|| ("retry", json!({}))),
        };
        let key = format!("commit{round}");
        let operation = Operation { key: &key, fence };
        assert!(
            k.commit_finalization(
                operation,
                run,
                &result,
                version,
                Lease {
                    generation: generation - 1,
                    ..lease
                },
                &conclusion
            )
            .is_err()
        );
        let reply = k.commit_finalization(operation, run, &result, version, lease, &conclusion)?;
        version += 1;
        if done {
            assert_eq!(
                k.commit_finalization(operation, run, &result, version - 1, lease, &conclusion)?,
                reply
            );
            assert_eq!(count(&k.db, "SELECT count(*) FROM timeline_outbox"), 1);
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM matter_results JOIN timeline_outbox ON finalization_reply_message_id=deterministic_message_id WHERE finalization_status='completed'"
                ),
                1
            );
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM worker_mailbox WHERE state='acked'"
                ),
                1
            );
            break;
        }
        let state:String=k.db.query_row("SELECT state FROM worker_mailbox WHERE lease_owner IS NULL AND lease_until IS NULL AND ack_at IS NULL",[],|row|row.get(0))?;
        let blocked = status == "unknown" || round == 2;
        assert_eq!(
            state,
            if status == "unknown" {
                "unknown"
            } else if blocked {
                "dead_letter"
            } else {
                "pending"
            }
        );
        let due = count(&k.db, "SELECT next_due_at FROM worker_mailbox");
        assert!(due > fence.now);
        assert!(
            k.claim_finalization(
                Operation {
                    key: "early",
                    fence
                },
                run,
                &result,
                version,
                due + 500
            )
            .is_err()
        );
        fence.now = due;
        if blocked {
            assert!(
                k.claim_finalization(
                    Operation {
                        key: "blocked",
                        fence
                    },
                    run,
                    &result,
                    version,
                    due + 500
                )
                .is_err()
            );
            if status == "unknown" {
                assert!(matches!(
                    k.erase_workspace(fence, false),
                    Err(Error::Unknown)
                ));
                assert!(matches!(
                    k.reopen_finalization(
                        Operation {
                            key: "unproven",
                            fence
                        },
                        run,
                        &result,
                        version
                    ),
                    Err(Error::Conflict)
                ));
                assert_eq!(
                    count(
                        &k.db,
                        "SELECT count(*) FROM worker_mailbox WHERE state='unknown'"
                    ),
                    1
                );
                assert_eq!(
                    count(
                        &k.db,
                        "SELECT count(*) FROM matter_results WHERE finalization_status='unknown'"
                    ),
                    1
                );
                return Ok(());
            }
            k.reopen_finalization(
                Operation {
                    key: "reopen",
                    fence,
                },
                run,
                &result,
                version,
            )?;
            version += 1;
            assert_eq!(
                count(
                    &k.db,
                    "SELECT attempts FROM worker_mailbox WHERE state='pending'"
                ),
                0
            );
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM matter_results WHERE finalization_error_json IS NULL AND needs_user_action_kind IS NULL AND finalization_status='pending'"
                ),
                1
            );
        }
    }
    Ok(())
}
#[test]
fn v10_finalization_retry_after_failure() -> Result<()> {
    finalization_sequence(1, "failed")
}
#[test]
fn v10_finalization_dead_letter_reopen() -> Result<()> {
    finalization_sequence(3, "failed")
}
#[test]
fn v10_finalization_unknown_requires_host_proof() -> Result<()> {
    finalization_sequence(1, "unknown")
}

#[test]
fn v10_timeline_o1_sealed_segments() -> Result<()> {
    let (dir, mut k, l) = fixture()?;
    let base = dir.path().join(hash(l.as_bytes()));
    for key in ["one", "two"] {
        k.enqueue_input(op(key), &l, key, key)?;
        k.commit_next_timeline_item(F, &l)?;
    }
    k.seal_and_rotate_segment(F, &l)?;
    k.verify_all_segments(F, &l)?;
    let sealed = base.join("0.jsonl");
    let original = fs::read(&sealed)?;
    fs::write(&sealed, b"tampered\n")?;
    let active = base.join("1.jsonl");
    k.enqueue_input(op("three"), &l, "three", "third")?;
    k.commit_next_timeline_item(F, &l)?;
    fs::OpenOptions::new()
        .append(true)
        .open(&active)?
        .write_all(b"partial")?;
    k.enqueue_input(op("four"), &l, "four", "fourth")?;
    assert!(matches!(k.append(F, &l, true), Err(Error::Unknown)));
    drop(k);
    let mut k = MatterKernelV10::open_isolated(dir.path())?;
    k.commit_next_timeline_item(F, &l)?;
    assert_eq!(fs::read_to_string(&active)?.lines().count(), 2);
    assert!(matches!(
        k.verify_all_segments(F, &l),
        Err(Error::DigestConflict)
    ));
    fs::write(&sealed, original)?;
    k.verify_all_segments(F, &l)?;
    let size = fs::metadata(&active)?.len();
    fs::OpenOptions::new()
        .write(true)
        .open(&active)?
        .set_len(size - 1)?;
    k.enqueue_input(op("five"), &l, "five", "fifth")?;
    assert!(matches!(
        k.commit_next_timeline_item(F, &l),
        Err(Error::DigestConflict)
    ));
    assert_eq!(fs::metadata(active)?.len(), size - 1);
    Ok(())
}
#[test]
fn v10_scheduler_leases_projection_and_context() -> Result<()> {
    let (_tmp, mut k, l) = fixture()?;
    let filter = DueScheduleFilter::default();
    let empty = k.peek_next_due_work(100, &filter)?;
    assert!(empty.ready_items.is_empty());
    assert_eq!(empty.next_wakeup_at_ms, Some(10100));
    let id = k.enqueue_input(op("input"), &l, "input", "hi")?;
    k.post_question(op("ask"), R, 1, &json!({"q":"hi"}))?;
    let context = k.read_task_turn_context("w", "m", "r", 0, Some(1), 8)?;
    assert_eq!(context.target.unwrap().seq, 1);
    assert!(k.read_task_turn_context("w", "m", "r", 1, None, 8).is_err());
    assert!(k.resolve_run_authority("w", "s", 0, 1)?.is_some());
    assert!(k.resolve_run_authority("other", "s", 0, 1)?.is_none());
    assert!(k.resolve_run_authority("w", "s", 1, 1)?.is_none());
    assert!(
        k.read_bot_projection_snapshot("w", "other", &l, None, 10)
            .is_err()
    );
    let p = k.read_bot_projection_snapshot("w", "bot", &l, None, 10)?;
    assert_eq!(p.attempts[0].attempt_id, id);
    assert_eq!(p.mailbox.len(), 1);
    let mut busy = DueScheduleFilter::default();
    busy.busy_background_bots.insert(("w".into(), "bot".into()));
    busy.busy_foreground_bots.insert(("w".into(), "bot".into()));
    let schedule = k.peek_next_due_work(100, &busy)?;
    assert!(
        schedule
            .ready_items
            .iter()
            .all(|i| i.kind == DueKind::Timeline)
    );
    assert!(schedule.next_wakeup_at_ms.is_none_or(|t| t > 100));
    let claimed = k.claim_next_due_input(op("claim"), &l, 150)?.unwrap();
    assert_eq!(claimed.attempt_id, id);
    assert_eq!(
        k.reclaim_expired_leases_batch(
            Operation {
                fence: Fence { now: 160, ..F },
                key: "reclaim"
            },
            100
        )?
        .inputs,
        1
    );
    k.set_workspace_mode("w", "host", 1, 160, WorkspaceMode::Paused)?;
    assert!(k.enqueue_input(op("denied"), &l, "other", "hi").is_err());
    assert!(
        k.acquire_or_renew_workspace_lease("w", "new", None, 170, 500)
            .is_err()
    );
    assert_eq!(
        k.acquire_or_renew_workspace_lease("w", "new", Some(1), 170, 500)?
            .generation,
        2
    );
    Ok(())
}
#[test]
fn v10_scheduler_empty_and_model_breakers() -> Result<()> {
    use ModelBreakerDecision::*;
    let tmp = tempfile::tempdir()?;
    let mut k = MatterKernelV10::open_isolated(tmp.path())?;
    k.initialize_workspace(F, 100000, "bot")?;
    assert_eq!(
        k.peek_next_due_work(100, &Default::default())?
            .next_wakeup_at_ms,
        None
    );
    k.record_model_breaker_failure(op("config"), "p", "config", 1, true)?;
    assert_eq!(k.is_model_breaker_open("w", "p", "config", 1, 99999)?, Open);
    assert_eq!(
        k.is_model_breaker_open("w", "p", "config", 2, 99999)?,
        Closed
    );
    k.record_model_breaker_failure(op("first"), "p", "network", 1, false)?;
    assert_eq!(
        k.peek_next_due_work(100, &Default::default())?
            .next_wakeup_at_ms,
        Some(60100)
    );
    assert_eq!(
        k.is_model_breaker_open("w", "p", "network", 1, 60100)?,
        ProbeDue
    );
    let later = |key| Operation {
        key,
        fence: Fence { now: 60100, ..F },
    };
    assert!(k.claim_model_breaker_probe(later("probe"), "p", "network", 1)?);
    assert!(!k.claim_model_breaker_probe(later("other"), "p", "network", 1)?);
    assert_eq!(
        k.record_model_breaker_failure(later("second"), "p", "network", 1, false)?
            .probe_at,
        None
    );
    k.reset_model_breaker_on_success(later("reset"), "p", "network", 1)?;
    assert_eq!(
        k.is_model_breaker_open("w", "p", "network", 1, 60101)?,
        Closed
    );
    Ok(())
}
#[test]
fn v10_scheduler_six_sources_gate_and_wait_cas() -> Result<()> {
    let (_tmp, mut k, l) = fixture()?;
    k.enqueue_input(op("q"), &l, "in", "hi")?;
    k.post_notice(op("n"), R, &json!({"message":"ready"}))?;
    k.record_model_breaker_failure(op("b"), "provider", "network", 1, false)?;
    k.db.execute_batch("INSERT INTO decision_gates VALUES('g','w','m',1,'','[{}]','open',NULL,'r','t','t',1);
INSERT INTO event_waits VALUES('wait','w','w','m',NULL,'timer_once',1,'{}','s','{}','t',103,'armed',NULL,'t','t',1);
INSERT INTO event_waits VALUES('other','w','w',NULL,'c','timer_once',1,'{}','s','{}','t',104,'armed',NULL,'t','t',1);
INSERT INTO matter_orphan_epochs VALUES('w','m',1,100,102,NULL,'pending');
UPDATE model_breakers SET probe_at=101;")?;
    let schedule = k.peek_next_due_work(105, &Default::default())?;
    assert_eq!(schedule.ready_items.len(), 6);
    assert!(
        schedule
            .ready_items
            .windows(2)
            .all(|p| p[0].due_at_ms <= p[1].due_at_ms)
    );
    k.answer_decision_gate(op("gate"), "g", 1, &json!(["yes"]))?;
    assert!(
        k.answer_decision_gate(op("stale"), "g", 1, &json!(["no"]))
            .is_err()
    );
    k.settle_bound_event_wait_with_notice(op("wait"), "wait", R, &json!({}))?;
    assert!(
        k.settle_bound_event_wait_with_notice(op("late"), "wait", R, &json!({}))
            .is_err()
    );
    assert!(
        k.settle_bound_event_wait_with_notice(op("other"), "other", R, &json!({}))
            .is_err()
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM event_waits WHERE status='armed'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE kind='notice'"
        ),
        2
    );
    Ok(())
}
#[test]
fn v10_independent_foreground_and_background() -> Result<()> {
    let (_tmp, mut k, l) = fixture()?;
    k.enqueue_input(op("input"), &l, "in", "hello")?;
    k.post_notice(op("mail"), R, &json!({}))?;
    for lane in 0..3 {
        let mut f = DueScheduleFilter::default();
        let blocked = match lane {
            0 => &mut f.busy_foreground_bots,
            1 => &mut f.busy_background_bots,
            _ => &mut f.open_breaker_bots,
        };
        blocked.insert(("w".into(), "bot".into()));
        let ready = k.peek_next_due_work(100, &f)?.ready_items;
        assert_eq!(ready.iter().any(|i| i.kind == DueKind::Input), lane != 0);
        assert_eq!(ready.iter().any(|i| i.kind == DueKind::Mail), lane == 0);
    }
    Ok(())
}
#[test]
fn v10_committed_unleased_head_recovers_before_pending() -> Result<()> {
    let (_tmp, mut k, l) = fixture()?;
    for key in ["first", "next"] {
        k.enqueue_input(op(key), &l, key, key)?;
    }
    let first = k.commit_next_timeline_item(F, &l)?.unwrap();
    // Preserve the durable index and bytes, removing only the final ack.
    k.db.execute(
        "UPDATE timeline_outbox SET state='committed',lease_until=NULL WHERE seq=1",
        [],
    )?;
    let ready = k.peek_next_due_work(100, &Default::default())?.ready_items;
    assert!(
        ready
            .iter()
            .any(|i| i.kind == DueKind::TimelineExpiry && i.key == l)
    );
    assert!(!ready.iter().any(|i| i.kind == DueKind::Timeline));
    assert_eq!(k.commit_next_timeline_item(F, &l)?, Some(first));
    assert!(
        k.peek_next_due_work(100, &Default::default())?
            .ready_items
            .iter()
            .any(|i| i.kind == DueKind::Timeline)
    );
    assert!(k.commit_next_timeline_item(F, &l)?.is_some());
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM timeline_outbox WHERE state='acked'"
        ),
        2
    );
    Ok(())
}
#[test]
fn v10_settled_authority_is_read_only() -> Result<()> {
    let (_tmp, mut k, _) = fixture()?;
    assert!(k.resolve_active_run_authority("w", "s", 0, 1)?.is_some());
    k.settle_run(op("end"), R, evidence("report"))?;
    let rec = k.resolve_run_authority("w", "s", 0, 1)?.unwrap();
    assert!(!rec.is_active_run);
    assert_eq!(rec.run.state, "settled");
    assert!(k.resolve_active_run_authority("w", "s", 0, 1)?.is_none());
    assert!(k.resolve_run_authority("other", "s", 0, 1)?.is_none());
    assert!(k.resolve_run_authority("w", "s", 1, 1)?.is_none());
    Ok(())
}

#[test]
fn scoped_input_pins_task_in_l_and_rejects_cross_task_replay() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    let task = TaskInput {
        surface: "tui",
        bot: "bot",
        matter: "m",
        expected_version: Some(1),
    };
    let enqueue = |k: &mut MatterKernelV10, key, target| {
        k.enqueue_scoped_input(op(key), &l, key, "hello", Some(target))
    };
    assert!(matches!(
        enqueue(
            &mut k,
            "stale",
            TaskInput {
                expected_version: Some(2),
                ..task
            }
        ),
        Err(Error::Conflict)
    ));
    assert!(
        enqueue(
            &mut k,
            "foreign",
            TaskInput {
                bot: "other",
                ..task
            }
        )
        .is_err()
    );
    let attempt = enqueue(&mut k, "op", task)?;
    k.db.execute("UPDATE matters SET revision=2 WHERE matter_id='m'", [])?;
    assert_eq!(attempt, enqueue(&mut k, "op", task)?);
    assert!(matches!(
        enqueue(
            &mut k,
            "op",
            TaskInput {
                matter: "other",
                ..task
            }
        ),
        Err(Error::OperationConflict)
    ));
    assert_eq!(count(&k.db, "SELECT count(*) FROM turn_attempts"), 1);
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM timeline_outbox t JOIN turn_attempts a ON t.deterministic_message_id=a.input_ref AND t.target_logical_conversation_id=a.logical_conversation_id WHERE payload_json->>'matterId'='m' AND payload_json->>'briefRevision'=1 AND payload_json->>'matterVersion'=1"
        ),
        1
    );
    Ok(())
}

#[test]
fn worktree_card_and_resource_commit_or_roll_back_together() -> Result<()> {
    let (dir, mut k, _) = fixture()?;
    let result = k.settle_run(op("settlement"), R, evidence("report"))?;
    let run = Run { version: 2, ..R };
    let proof = json!({"operationId":"card","status":"merged"});
    let data = json!({"verifiedReceipt":proof});
    let save = |k: &mut MatterKernelV10, revision, receipt| {
        k.save_worktree_card(
            op("card"),
            WorktreeCard {
                bot: "bot",
                run,
                request_digest: "digest",
                resource_revision: revision,
                resource_state: "claimed",
                resource_data: &data,
                receipt,
            },
        )
    };
    save(&mut k, 0, None)?;
    let before = count(&k.db, "SELECT projection_seq FROM workspace_writer");
    assert!(save(&mut k, 0, Some(&proof)).is_err());
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM control_operations WHERE state='pending' AND receipt_json IS NULL"
        ),
        1
    );
    assert_eq!(
        count(&k.db, "SELECT resource_revision FROM run_resources"),
        1
    );
    save(&mut k, 1, Some(&proof))?;
    save(&mut k, 1, Some(&proof))?;
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM control_operations WHERE state='committed' AND receipt_json->>'status'='merged'"
        ),
        1
    );
    assert_eq!(
        count(&k.db, "SELECT resource_revision FROM run_resources"),
        2
    );
    assert_eq!(
        count(&k.db, "SELECT projection_seq FROM workspace_writer"),
        before + 1
    );
    assert!(save(&mut k, 2, None).is_err());
    let mut writer = MaintenanceWriter::open_isolated(dir.path())?;
    assert!(
        writer
            .0
            .execute(
                "UPDATE control_operations SET state='unknown',receipt_json=NULL",
                []
            )
            .is_err()
    );
    writer.update_run_resource("r", 2, "cleaned", "gc", &json!({}))?;
    assert_eq!(
        count(&k.db, "SELECT projection_seq FROM workspace_writer"),
        before + 1
    );
    assert_eq!(count(&k.db, "SELECT count(*) FROM matter_results"), 1);
    assert!(
        k.db.prepare("SELECT 1 FROM matter_results WHERE result_id=?")?
            .exists([result])?
    );
    Ok(())
}

#[test]
fn latest_run_review_truth_is_versioned_and_bound_to_the_exact_epoch() -> Result<()> {
    let (_dir, mut k, _) = fixture()?;
    let result = k.settle_run(op("settle"), R, evidence("report"))?;
    let run = Run { version: 2, ..R };
    let review = json!({"proof":"ref"});
    for (idx, state) in ["infra_unavailable", "rejected", "passed"]
        .into_iter()
        .enumerate()
    {
        let v = idx as i64 + 1;
        let key = format!("review-{v}");
        let record = k.record_verification(op(&key), run, &result, v, state, &review)?;
        assert_eq!(
            k.record_verification(op(&key), run, &result, v, state, &review)?,
            record
        );
        assert!(
            k.record_verification(op("stale"), run, &result, v, "blocked", &review)
                .is_err()
        );
        assert!(
            k.record_verification(
                op("other-epoch"),
                Run { epoch: 1, ..run },
                &result,
                v + 1,
                "blocked",
                &review
            )
            .is_err()
        );
        assert_eq!(count(&k.db, "SELECT count(*) FROM review_history"), v);
        assert_eq!(
            k.db.query_row("SELECT verification_status FROM matter_results", [], |r| {
                r.get::<_, String>(0)
            })?,
            state
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM worker_mailbox WHERE kind='settled'"
            ),
            1
        );
    }
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM review_history WHERE status IN ('pending','infra_unavailable','rejected')"
        ),
        3
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_results WHERE execution_outcome='completed' AND finalization_status='pending'"
        ),
        1
    );
    Ok(())
}

#[test]
fn exhausted_finalization_retains_errors_and_fences_stale_manual_retries() -> Result<()> {
    let (_dir, mut k, _) = fixture()?;
    let result = k.settle_run(op("settle"), R, evidence("a"))?;
    let run = Run { version: 2, ..R };
    let mut f = F;
    let mut v = 1;
    for round in 1..=3 {
        let key = format!("claim{round}");
        let receipt = k.claim_finalization(
            Operation {
                key: &key,
                fence: f,
            },
            run,
            &result,
            v,
            f.now + 500,
        )?;
        let [seq, generation, version]: [i64; 3] = serde_json::from_str(&receipt)?;
        let key = format!("fail{round}");
        k.commit_finalization(
            Operation {
                key: &key,
                fence: f,
            },
            run,
            &result,
            v + 1,
            Lease {
                seq,
                generation,
                version,
                owner: f.owner,
            },
            &Conclusion {
                status: "failed",
                summary: None,
                error: Some(json!({"code":"model_timeout","turn":round})),
                action: Some(("retry", json!({}))),
            },
        )?;
        v += 2;
        f.now = count(&k.db, "SELECT next_due_at FROM worker_mailbox");
    }
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE state='dead_letter'"
        ),
        1
    );
    assert!(
        k.reopen_finalization(
            Operation {
                key: "other",
                fence: Fence {
                    workspace: "other",
                    ..f
                }
            },
            run,
            &result,
            v
        )
        .is_err()
    );
    let retry = Operation {
        key: "manual",
        fence: f,
    };
    assert_eq!(k.reopen_finalization(retry, run, &result, v)?, result);
    assert_eq!(k.reopen_finalization(retry, run, &result, v)?, result);
    assert!(
        k.reopen_finalization(
            Operation {
                key: "stale",
                fence: f
            },
            run,
            &result,
            v
        )
        .is_err()
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM finalization_failures WHERE error_json->>'code'='model_timeout' AND error_json->>'turn'=version/2"
        ),
        3
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE attempts=0 AND state='pending'"
        ),
        1
    );
    Ok(())
}

#[test]
fn termination_proof_distinguishes_unstarted_and_executed_runs() -> Result<()> {
    use TerminationKind::*;
    for kind in [
        ApprovalDenied,
        QueueCancelled,
        LaunchFailed,
        WorkerCancelled { lease_token: 1 },
        WorkerFailed { lease_token: 1 },
    ] {
        let (_dir, mut k, l) = fixture()?;
        let executed = matches!(kind, WorkerCancelled { .. } | WorkerFailed { .. });
        let digest = hash(b"host decision");
        let proof = HostTermination {
            session: "s",
            attempt: 1,
            kind,
            failure_code: None,
            checkout_failure: None,
            receipt_digest: &digest,
        };
        if !executed {
            assert!(k.record_termination(op("proof"), R, proof).is_err());
            k.db.execute_batch("DELETE FROM matter_run_leases; UPDATE matter_runs SET state='reserved',started_at=NULL")?;
        }
        assert!(
            k.terminate_without_report(op("finish"), R, "proof", proof)
                .is_err()
        );
        assert!(
            k.record_termination(
                op("proof"),
                R,
                HostTermination {
                    attempt: 2,
                    ..proof
                }
            )
            .is_err()
        );
        assert!(
            k.record_termination(
                op("proof"),
                R,
                HostTermination {
                    session: "foreign",
                    ..proof
                }
            )
            .is_err()
        );
        k.record_termination(op("proof"), R, proof)?;
        assert!(
            k.terminate_without_report(op("finish"), R, "foreign", proof)
                .is_err()
        );
        let key = k.terminate_without_report(op("finish"), R, "proof", proof)?;
        assert_eq!(
            k.terminate_without_report(op("finish"), R, "proof", proof)?,
            key
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM matter_activities WHERE operation_id='finish'"
            ),
            1
        );
        assert_eq!(
            count(&k.db, "SELECT count(*) FROM matter_results"),
            i64::from(executed)
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM matter_results WHERE verification_status='skipped' AND execution_outcome IN ('failed','cancelled')"
            ),
            i64::from(executed)
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM worker_mailbox WHERE kind='settled'"
            ),
            i64::from(executed)
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM matter_run_leases WHERE state='released'"
            ),
            i64::from(executed)
        );
        assert_eq!(k.commit_next_timeline_item(F, &l)?.is_some(), !executed);
        assert!(k.commit_next_timeline_item(F, &l)?.is_none());
    }
    Ok(())
}

#[test]
fn termination_proof_cannot_release_a_changed_lease() -> Result<()> {
    let (_dir, mut k, _) = fixture()?;
    let digest = hash(b"host decision");
    let proof = HostTermination {
        session: "s",
        attempt: 1,
        kind: TerminationKind::WorkerFailed { lease_token: 1 },
        failure_code: None,
        checkout_failure: None,
        receipt_digest: &digest,
    };
    k.record_termination(op("proof"), R, proof)?;
    k.db.execute_batch("UPDATE matter_run_leases SET fencing_token=2")?;
    assert!(
        k.terminate_without_report(op("finish"), R, "proof", proof)
            .is_err()
    );
    k.retain_unknown_execution(op("unconfirmed"), R)?;
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_runs WHERE state='effect_unknown'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_run_leases WHERE state='active'"
        ),
        1
    );
    assert_eq!(count(&k.db, "SELECT count(*) FROM matter_results"), 0);
    Ok(())
}

#[test]
fn scheduler_only_discovers_the_live_owners_unexpired_work() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    k.enqueue_input(op("queue"), &l, "i", "hello")?;
    let mut filter = DueScheduleFilter {
        writer_owner: Some("other".into()),
        sources: Some(vec![DueKind::Timeline]),
        ..Default::default()
    };
    assert!(k.peek_next_due_work(100, &filter)?.ready_items.is_empty());
    filter.writer_owner = Some(F.owner.into());
    let ready = k.peek_next_due_work(100, &filter)?.ready_items;
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].kind, DueKind::Timeline);
    assert_eq!(ready[0].key, l);
    assert!(k.peek_next_due_work(10001, &filter)?.ready_items.is_empty());
    assert!(k.commit_next_timeline_item(F, &l)?.is_some());
    assert!(k.peek_next_due_work(100, &filter)?.ready_items.is_empty());
    Ok(())
}

fn preparation_fixture() -> Result<(tempfile::TempDir, MatterKernelV10)> {
    let dir = tempfile::tempdir()?;
    let mut k = MatterKernelV10::open_isolated(dir.path())?;
    let l = k.initialize_workspace(F, 10000, "bot")?;
    k.admit(Some("bot")).unwrap();
    k.db.execute("INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at) VALUES('m','w','bot',?,1,1,'{}','pending','code_patch',100,100)",[l])?;
    Ok((dir, k))
}
fn host_write(db: &Connection) -> crate::matter::MatterWrite<'_> {
    crate::matter::MatterWrite {
        fence: Some(F),
        hook: None,
        read: crate::matter::MatterRead {
            db,
            scope: "w",
            version: 10,
        },
    }
}
fn prepare_request() -> DispatchPreparation<'static> {
    DispatchPreparation {
        operation: "op",
        matter: "m",
        session: "session",
        brief_revision: 1,
        epoch: 0,
        attempt: 1,
    }
}
#[test]
fn preparation_crash_forbids_git_replay_and_default_erase() -> Result<()> {
    let (_dir, mut k) = preparation_fixture()?;
    let tx = k.db.transaction()?;
    drop(
        host_write(&tx)
            .begin_worker_preparation(prepare_request())
            .unwrap(),
    );
    tx.commit()?;
    assert!(
        host_write(&k.db)
            .begin_worker_preparation(prepare_request())
            .is_err()
    );
    assert_eq!(count(&k.db, "SELECT count(*) FROM matter_runs"), 0);
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM control_operations WHERE state='unknown'"
        ),
        1
    );
    assert!(matches!(k.erase_workspace(F, false), Err(Error::Unknown)));
    k.erase_workspace(F, true)?;
    assert_eq!(
        count(&k.db, "SELECT count(*) FROM dispatch_preparations"),
        0
    );
    Ok(())
}
#[test]
fn preparation_commits_reservation_and_independent_checkpoint_cas() -> Result<()> {
    let (_dir, mut k) = preparation_fixture()?;
    let tx = k.db.transaction()?;
    let token = host_write(&tx)
        .begin_worker_preparation(prepare_request())
        .unwrap();
    tx.commit()?;
    let mut c = WorkerCheckpoint {
        plan_id: "p".into(),
        version: 0,
        resume: json!({"initialAttemptId":"attempt"}),
        progress: json!({"phase":"queued"}),
    };
    let run = json!({"sessionId":"session","planId":"p","attemptNo":1,"briefRevision":1,"state":"queued","executionMode":"write","isolation":"worktree","git":{"worktreePath":"/fixture"},"executionContract":{"executionMode":"write","deliveryContract":"code_patch","isolation":"worktree"}});
    let tx = k.db.transaction()?;
    host_write(&tx)
        .reserve_prepared_worker(token, &run, &c)
        .unwrap();
    tx.commit()?;
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM dispatch_preparations JOIN control_operations USING(scope,principal,operation_id,state) JOIN matter_runs USING(run_id) JOIN run_resources USING(run_id) WHERE dispatch_preparations.state='committed' AND matter_runs.state='reserved'"
        ),
        1
    );
    let writer = host_write(&k.db);
    c.version = 1;
    c.progress = json!({"phase":"queued","workerTurnsUsed":1});
    assert_eq!(writer.checkpoint_worker("session", &c).unwrap(), 2);
    assert!(writer.checkpoint_worker("session", &c).is_err());
    c.version = 2;
    c.resume["plan"] = run;
    assert!(writer.checkpoint_worker("session", &c).is_err());
    assert_eq!(writer.worker_checkpoint("p").unwrap().unwrap().version, 2);
    assert_eq!(
        count(&k.db, "SELECT resource_revision FROM run_resources"),
        1
    );
    assert_eq!(count(&k.db, "SELECT revision FROM matters"), 1);
    k.erase_workspace(F, false)?;
    assert_eq!(count(&k.db, "SELECT count(*) FROM worker_checkpoints"), 0);
    Ok(())
}

#[test]
fn preparation_selection_is_read_only_and_cancel_is_idempotent() -> Result<()> {
    let (_dir, mut k) = preparation_fixture()?;
    let tx = k.db.transaction()?;
    let w = host_write(&tx);
    let p = w.begin_worker_preparation(prepare_request()).unwrap();
    w.block_target_selection(
        p,
        "plan",
        &json!({"executionMode":"write","requestedIsolation":"auto"}),
        &["a".into(), "b".into()],
    )
    .unwrap();
    assert_eq!(w.run("m", "session", 0).unwrap()["state"], "blocked");
    assert_eq!(w.runs("m", 0, 10, true).unwrap().len(), 1);
    tx.commit()?;
    let tx = k.db.transaction()?;
    let w = host_write(&tx);
    assert!(
        w.begin_worker_preparation(DispatchPreparation {
            attempt: 2,
            ..prepare_request()
        })
        .is_err()
    );
    tx.rollback()?;
    let tx = k.db.transaction()?;
    let w = host_write(&tx);
    let retry = w
        .begin_worker_preparation(DispatchPreparation {
            attempt: 2,
            operation: "correct",
            ..prepare_request()
        })
        .unwrap();
    assert_eq!(
        count(
            &tx,
            "SELECT count(*) FROM dispatch_preparations WHERE state='superseded'"
        ),
        1
    );
    w.block_target_selection(
        retry,
        "plan",
        &json!({"executionMode":"write"}),
        &["a".into(), "b".into()],
    )
    .unwrap();
    w.cancel_blocked_preparations("m").unwrap();
    w.cancel_blocked_preparations("m").unwrap();
    assert_eq!(w.run("m", "session", 0).unwrap()["hostStatus"], "cancelled");
    assert!(w.runs("m", 0, 10, true).unwrap().is_empty());
    tx.commit()?;
    for table in [
        "matter_runs",
        "worker_checkpoints",
        "matter_run_leases",
        "worker_mailbox",
        "matter_results",
    ] {
        assert_eq!(count(&k.db, &format!("SELECT count(*) FROM {table}")), 0);
    }
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM timeline_outbox WHERE purpose='cancelled'"
        ),
        1
    );
    k.erase_workspace(F, false)?;
    Ok(())
}

#[test]
fn review_slot_requires_explicit_pair_and_matching_generation() -> Result<()> {
    let (_dir, mut k, _) = fixture()?;
    k.db.execute_batch(r#"
        INSERT INTO matter_session_owners VALUES('w','rev-session','m');
        INSERT INTO matter_runs VALUES('rev','w','m',1,'rev-session',4,2,'read_only','worktree','research_report',
         '{"kind":"review","read_only":true,"base_ref":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}','digest','reserved',1,NULL,NULL);
        INSERT OR REPLACE INTO run_resources VALUES('r',1,'live',NULL,'{"deliveryBinding":{"worktreePath":"/main"}}');
        INSERT INTO run_resources VALUES('rev',1,'live',NULL,'{"deliveryBinding":{"worktreePath":"/review","readOnlyReview":true,"baselineCommit":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}');
    "#)?;
    let review = Run {
        matter: "m",
        run: "rev",
        epoch: 4,
        version: 1,
    };
    assert!(review.check(&k.db, "w").is_err());
    let insert = "INSERT INTO frozen_review_pairs VALUES('w','m',1,'r','s',0,1,'rev','rev-session',4,?,?,'/main','/review')";
    let baseline = "a".repeat(40);
    assert!(k.db.execute(insert, params![1, baseline]).is_err());
    assert!(k.db.execute(insert, params![2, "b".repeat(40)]).is_err());
    k.db.execute(insert, params![2, baseline])?;
    assert_eq!(review.check(&k.db, "w")?, "reserved");
    assert!(review.check(&k.db, "other").is_err());
    assert!(
        Run {
            version: 2,
            ..review
        }
        .check(&k.db, "w")
        .is_err()
    );
    assert!(Run { epoch: 3, ..review }.check(&k.db, "w").is_err());
    assert!(
        k.resolve_active_run_authority("w", "rev-session", 4, 1)?
            .is_none()
    );
    assert!(
        k.resolve_active_run_authority("w", "rev-session", 4, 2)?
            .is_some()
    );
    k.db.execute(
        "UPDATE matters SET brief_revision=2 WHERE matter_id='m'",
        [],
    )?;
    assert!(review.check(&k.db, "w").is_err());
    assert!(R.check(&k.db, "w").is_err());
    k.erase_workspace(F, false)?;
    assert_eq!(count(&k.db, "SELECT count(*) FROM frozen_review_pairs"), 0);
    Ok(())
}

#[test]
fn task_turn_claim_skips_notices_and_refuses_duplicate_leases() -> Result<()> {
    let (_dir, mut k, _) = fixture()?;
    k.post_notice(op("notice"), R, &json!({"reason":"progress"}))?;
    k.post_question(op("question"), R, 1, &json!({"question":"next?"}))?;
    let filter = DueScheduleFilter {
        sources: Some(vec![DueKind::Mail]),
        task_turns_only: true,
        ..Default::default()
    };
    let item = k
        .peek_next_due_work(F.now, &filter)?
        .ready_items
        .pop()
        .unwrap();
    assert_eq!(item.key, json!(["r", 0, 2]).to_string());
    assert!(
        k.claim_task_turn(op("wrong"), "other", &item.key, 300)
            .is_err()
    );
    assert!(
        k.claim_task_turn(
            op("notice-claim"),
            "bot",
            &json!(["r", 0, 1]).to_string(),
            300
        )
        .is_err()
    );
    let target = k
        .claim_task_turn(op("claim"), "bot", &item.key, 300)?
        .target
        .unwrap();
    assert_eq!((target.seq, target.kind.as_str()), (2, "question"));
    assert!(
        k.claim_task_turn(op("again"), "bot", &item.key, 300)
            .is_err()
    );
    assert!(k.peek_next_due_work(F.now, &filter)?.ready_items.is_empty());
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE kind='notice' AND state='pending'"
        ),
        1
    );
    Ok(())
}

#[test]
fn task_transport_correlates_native_terminal_without_a_chat_write() -> Result<()> {
    let (_dir, mut k, _) = fixture()?;
    k.admit(Some("bot")).unwrap();
    k.post_question(op("q"), R, 1, &json!({"question":"next?"}))?;
    let snap = k.claim_task_turn(op("claim"), "bot", &json!(["r", 0, 1]).to_string(), 300)?;
    let mail = snap.target.unwrap();
    let mut req = TaskTransport {
        workspace: "w".into(),
        bot: "bot".into(),
        matter: "m".into(),
        run: "r".into(),
        epoch: 0,
        version: snap.authority.run.version,
        seq: 1,
        generation: 1,
        lease_generation: mail.lease_generation,
        attempt: "a".into(),
    };
    let tx = k.db.transaction()?;
    let writer = host_write(&tx);
    writer
        .record_task_transport(&req, "new-session", "codex", None)
        .unwrap();
    assert_eq!(
        count(
            &tx,
            "SELECT count(*) FROM control_operations WHERE principal='task-transport' AND state='unknown'"
        ),
        1
    );
    assert!(
        writer
            .record_task_transport(&req, "new-session", "codex", None)
            .is_err()
    );
    assert!(
        writer
            .record_task_transport(&req, "other-session", "codex", Some("completed"))
            .is_err()
    );
    req.generation += 1;
    assert!(
        writer
            .record_task_transport(&req, "new-session", "codex", Some("completed"))
            .is_err()
    );
    req.generation -= 1;
    assert!(
        writer
            .record_task_transport(&req, "new-session", "codex", Some("unknown"))
            .is_err()
    );
    tx.execute(
        "UPDATE worker_mailbox SET lease_until=? WHERE state='leased'",
        [F.now],
    )?;
    assert!(
        writer
            .record_task_transport(&req, "new-session", "codex", Some("completed"))
            .is_err()
    );
    tx.execute(
        "UPDATE worker_mailbox SET lease_until=300 WHERE state='leased'",
        [],
    )?;
    writer
        .record_task_transport(&req, "new-session", "codex", Some("completed"))
        .unwrap();
    assert_eq!(
        count(
            &tx,
            "SELECT count(*) FROM control_operations WHERE principal='task-transport' AND state='committed' AND receipt_json NOT LIKE '%new-session%'"
        ),
        1
    );
    assert_eq!(count(&tx, "SELECT count(*) FROM timeline_outbox"), 0);
    assert_eq!(
        count(
            &tx,
            "SELECT count(*) FROM worker_mailbox WHERE state='leased'"
        ),
        1
    );
    tx.execute(
        "UPDATE worker_mailbox SET lease_generation=lease_generation+1 WHERE state='leased'",
        [],
    )?;
    req.lease_generation += 1;
    req.attempt = "b".into();
    assert!(
        writer
            .record_task_transport(&req, "new-session", "codex", None)
            .is_err()
    );
    writer
        .record_task_transport(&req, "fresh-session", "codex", None)
        .unwrap();
    tx.commit()?;
    Ok(())
}

#[test]
fn r46_historical_worker_intervals_prove_each_epoch_without_replaying() -> Result<()> {
    let (_dir, k) = preparation_fixture()?;
    let worker = host_write(&k.db);
    let identity = |turn: &str| json!({"runId":"plan","attemptId":turn,"turnId":turn,"runtimeInstanceId":"engine"});
    let checkpoint = |turn: &str| WorkerCheckpoint {
        plan_id: "plan".into(),
        version: 0,
        resume: json!({"workerConversationId":"session","initialAttemptId":turn,"runtimeAdmission":{"identity":identity(turn)}}),
        progress: json!({"phase":"queued"}),
    };
    let run = json!({"sessionId":"session","planId":"plan","attemptNo":1,"briefRevision":1,"state":"queued","executionMode":"write","isolation":"worktree","git":{"worktreePath":"/fixture"},"executionContract":{"executionMode":"write","deliveryContract":"code_patch","isolation":"worktree"}});
    let first = worker.begin_worker_preparation(prepare_request()).unwrap();
    let id = worker
        .reserve_prepared_worker(first, &run, &checkpoint("first"))
        .unwrap();
    k.db.execute(
        "UPDATE matter_runs SET state='settled',started_at=100,ended_at=300 WHERE run_id=?",
        [id],
    )?;
    let next = worker
        .begin_worker_preparation(DispatchPreparation {
            epoch: 1,
            operation: "next",
            ..prepare_request()
        })
        .unwrap();
    let second = worker
        .reserve_prepared_worker(next, &run, &checkpoint("second"))
        .unwrap();
    let mut other = identity("first");
    other["runtimeInstanceId"] = json!("swapped");
    let read = |conversation: &str| {
        crate::matter::MatterQuery::historical_worker_intervals(
            "session",
            conversation,
            vec![
                identity("second"),
                identity("first"),
                other.clone(),
                identity("missing"),
            ],
        )
        .in_snapshot(&worker.read)
        .unwrap()
    };
    assert_eq!(read("other"), vec![None; 4]);
    assert_eq!(read("session"), vec![None, Some((100, 300)), None, None]);
    k.db.execute(
        "UPDATE matter_runs SET state='settled',started_at=500,ended_at=1200 WHERE run_id=?",
        [&second],
    )?;
    assert_eq!(
        read("session"),
        vec![Some((500, 1200)), Some((100, 300)), None, None]
    );
    k.db.execute(
        "UPDATE worker_checkpoints SET resume_json=? WHERE run_id=?",
        params![checkpoint("first").resume.to_string(), second],
    )?;
    assert_eq!(read("session"), vec![None; 4]);
    Ok(())
}

#[test]
fn explicit_followup_swaps_only_the_current_checkpoint() -> Result<()> {
    let (_dir, mut k) = preparation_fixture()?;
    let mut checkpoint = WorkerCheckpoint {
        plan_id: "p".into(),
        version: 0,
        resume: json!({"initialAttemptId":"first"}),
        progress: json!({"phase":"queued"}),
    };
    let run = json!({"sessionId":"session","planId":"p","attemptNo":1,"briefRevision":1,"state":"queued","executionMode":"write","isolation":"worktree","git":{"worktreePath":"/fixture"},"executionContract":{"executionMode":"write","deliveryContract":"code_patch","isolation":"worktree"}});
    let writer = host_write(&k.db);
    let first = writer.begin_worker_preparation(prepare_request()).unwrap();
    let first = writer
        .reserve_prepared_worker(first, &run, &checkpoint)
        .unwrap();
    let next = || DispatchPreparation {
        epoch: 1,
        operation: "next",
        ..prepare_request()
    };
    assert!(writer.begin_worker_preparation(next()).is_err());
    k.db.execute(
        "UPDATE matter_runs SET state='settled',ended_at=101 WHERE run_id=?",
        [&first],
    )?;
    assert!(
        writer
            .begin_worker_preparation(DispatchPreparation { epoch: 2, ..next() })
            .is_err()
    );
    let token = writer.begin_worker_preparation(next()).unwrap();
    checkpoint.resume["initialAttemptId"] = json!("second");
    let tx = k.db.transaction()?;
    let second = host_write(&tx)
        .reserve_prepared_worker(token, &run, &checkpoint)
        .unwrap();
    tx.commit()?;
    assert!(valid_registration(&second));
    assert_ne!(second, first);
    let writer = host_write(&k.db);
    checkpoint.version = 1;
    assert!(writer.checkpoint_worker(&first, &checkpoint).is_err());
    assert_eq!(writer.checkpoint_worker(&second, &checkpoint).unwrap(), 2);
    assert_eq!(
        writer.worker_checkpoint("p").unwrap().unwrap().resume["initialAttemptId"],
        "second"
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_checkpoints WHERE version=1 AND resume_json->>'initialAttemptId'='first'"
        ),
        1
    );
    assert!(
        super::maintenance::resource_cas(&k.db, &first, 1, "live", "stale", &json!({})).is_err()
    );
    k.erase_workspace(F, false)?;
    assert_eq!(count(&k.db, "SELECT count(*) FROM worker_plan_heads"), 0);
    Ok(())
}

fn parked_fixture() -> Result<(tempfile::TempDir, MatterKernelV10)> {
    let (dir, mut k, _) = fixture()?;
    k.admit(Some("bot")).unwrap();
    let c = WorkerCheckpoint {
        plan_id: "p".into(),
        version: 1,
        resume: json!({"initialAttemptId":"first","executionGeneration":"g","agentWaitMessageId":"call"}),
        progress: json!({"phase":"waiting_agent","runner":{"blockedReason":"waiting_parent_agent"}}),
    };
    k.db.execute(
        "INSERT INTO worker_checkpoints VALUES('r','p',1,?,'{}',100)",
        [c.resume.to_string()],
    )?;
    k.db.execute("INSERT INTO worker_plan_heads VALUES('p','r')", [])?;
    let payload = json!({"checkpointRef":"worker","payload":{"text":"ready?"}});
    {
        let tx = k.db.transaction()?;
        assert!(
            host_write(&tx)
                .park_worker_question("r", 2, &c, "call", &payload)
                .is_err()
        );
    }
    let tx = k.db.transaction()?;
    host_write(&tx)
        .park_worker_question("r", 1, &c, "call", &payload)
        .unwrap();
    tx.commit()?;
    Ok((dir, k))
}
#[test]
fn parked_cancellation_requires_current_proof_and_never_reacquires_execution() -> Result<()> {
    let (_dir, mut k) = parked_fixture()?;
    let r = Run { version: 2, ..R };
    let digest = hash(b"confirmed stop");
    let proof = HostTermination {
        session: "s",
        attempt: 1,
        failure_code: None,
        checkout_failure: None,
        receipt_digest: &digest,
        kind: TerminationKind::ParkedCancelled {
            released_token: 1,
            question_seq: 1,
            checkpoint_version: 2,
        },
    };
    for (token, seq, version) in [(2, 1, 2), (1, 2, 2), (1, 1, 3)] {
        assert!(
            k.record_termination(
                op("invalid"),
                r,
                HostTermination {
                    kind: TerminationKind::ParkedCancelled {
                        released_token: token,
                        question_seq: seq,
                        checkpoint_version: version
                    },
                    ..proof
                }
            )
            .is_err()
        );
    }
    k.record_termination(op("proof"), r, proof)?;
    let result = k.terminate_without_report(op("cancel"), r, "proof", proof)?;
    assert_eq!(
        result,
        k.terminate_without_report(op("cancel"), r, "proof", proof)?
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE kind='question' AND state='cancelled'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE kind='settled' AND state='pending'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_results WHERE execution_outcome='cancelled' AND verification_status='skipped'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_run_leases WHERE state='released' AND fencing_token=1"
        ),
        1
    );
    let (_dir, mut k) = parked_fixture()?;
    k.record_termination(op("proof"), r, proof)?;
    k.claim_due_mail(op("lease"), r, 200)?;
    assert!(
        k.terminate_without_report(op("cancel"), r, "proof", proof)
            .is_err()
    );
    k.post_answer(op("answer"), r, LEASE, &json!({"answer":"yes"}))?;
    assert!(
        k.terminate_without_report(op("cancel"), r, "proof", proof)
            .is_err()
    );
    assert_eq!(count(&k.db, "SELECT count(*) FROM matter_results"), 0);
    Ok(())
}
#[test]
fn answer_consumption_and_resume_are_distinct_fenced_facts() -> Result<()> {
    let (_dir, mut k) = parked_fixture()?;
    let r = Run { version: 2, ..R };
    k.claim_due_mail(op("lease"), r, 200)?;
    k.post_answer(op("answer"), r, LEASE, &json!({"answer":"yes"}))?;
    let filter = DueScheduleFilter {
        sources: Some(vec![DueKind::WorkerAnswer]),
        task_turns_only: true,
        ..Default::default()
    };
    let key = k
        .peek_next_due_work(100, &filter)?
        .ready_items
        .remove(0)
        .key;
    assert!(
        k.consume_worker_answer(op("wrong"), "foreign", &key)
            .is_err()
    );
    k.db.execute("UPDATE matter_run_leases SET state='active'", [])?;
    assert!(k.consume_worker_answer(op("busy"), "bot", &key).is_err());
    k.db.execute("UPDATE matter_run_leases SET state='released'", [])?;
    let receipt = k.consume_worker_answer(op("consume"), "bot", &key)?;
    assert_eq!(
        k.consume_worker_answer(op("consume"), "bot", &key)?,
        receipt
    );
    assert!(k.consume_worker_answer(op("dup"), "bot", &key).is_err());
    assert!(k.peek_next_due_work(100, &filter)?.ready_items.is_empty());
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_runs WHERE state='waiting' AND epoch=0 AND attempt_no=1"
        ),
        1
    );
    let writer = host_write(&k.db);
    let checkpoint = writer.worker_checkpoint("p").unwrap().unwrap();
    assert_eq!(checkpoint.resume["followUpPrompt"], "yes");
    assert_ne!(checkpoint.resume["initialAttemptId"], "first");
    assert!(writer.admit_answered_worker("m", "r", 1, 104).is_err());
    writer.admit_answered_worker("m", "r", 0, 104).unwrap();
    assert!(writer.admit_answered_worker("m", "r", 0, 105).is_err());
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM control_operations WHERE method='resume_worker'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_runs WHERE state='running' AND run_id='r' AND epoch=0 AND attempt_no=1"
        ),
        1
    );
    Ok(())
}

#[test]
fn foreground_boundary_cas_receipt_and_erase_guard() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    let initial = k.foreground_head("w", "bot", &l)?;
    let first = k.rotate_foreground(op("reset"), "bot", &l, initial.revision, "a", None)?;
    assert_eq!(first.generation, 1);
    assert_eq!(
        first.boundary_id,
        k.foreground_receipt(op("reset"), "bot", &l, "a")?
            .unwrap()
            .boundary_id
    );
    assert!(matches!(
        k.foreground_receipt(op("reset"), "bot", &l, "b"),
        Err(Error::OperationConflict)
    ));
    assert!(matches!(
        k.rotate_foreground(op("stale"), "bot", &l, initial.revision, "c", None),
        Err(Error::Conflict)
    ));
    assert!(k.foreground_head("w", "other", &l).is_err());
    k.enqueue_input(op("queued"), &l, "i", "hello")?;
    let h = k.foreground_head("w", "bot", &l)?;
    assert!(matches!(
        k.rotate_foreground(op("busy"), "bot", &l, h.revision, "d", None),
        Err(Error::Conflict)
    ));
    k.claim_next_due_input(op("claim"), &l, 500)?.unwrap();
    assert!(matches!(k.erase_workspace(F, false), Err(Error::Unknown)));
    k.erase_workspace(F, true)?;
    assert_eq!(
        count(&k.db, "SELECT count(*) FROM foreground_boundaries"),
        0
    );
    Ok(())
}

#[test]
fn input_admission_retry_is_immutable_and_answer_is_fenced() -> Result<()> {
    use peer_protocol::runtime_harness::{LockedConversationRuntime, RuntimeBinding, RuntimeKind};
    let (_dir, mut k, l) = fixture()?;
    let admission = InputAdmission {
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
    let root = k.enqueue_admitted_input(
        op("submit"),
        &l,
        "input",
        "old message",
        None,
        Some(&admission),
    )?;
    assert!(
        k.db.execute("UPDATE input_admissions SET generation=1", [])
            .is_err()
    );
    let fail = FailureFacts::new(FailureStage::ModelLoad, CauseCode::ModelLoadFailed)
        .bind(
            FailureSubjectV1::Attempt {
                attempt_id: root.clone(),
            },
            None,
            true,
            false,
        )
        .unwrap();
    k.transition_attempt(op("fail"), &root, 1, Transition::Failed(&fail))?;
    let h = k.foreground_head("w", "bot", &l)?;
    k.rotate_foreground(op("reset"), "bot", &l, h.revision, "clear", None)?;
    assert!(matches!(
        k.enqueue_admitted_input(op("stale"), &l, "other", "reject", None, Some(&admission)),
        Err(Error::Conflict)
    ));
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM timeline_outbox WHERE entity_kind='input'"
        ),
        1
    );
    let child = k.retry_attempt(op("retry"), &root, 2)?;
    assert_ne!(child, root);
    let mut a = k.claim_next_due_input(op("claim"), &l, 800)?.unwrap();
    assert_eq!(a.attempt_id, child);
    assert!(k.claimed_input(F, "other", &l, &a)?.is_none());
    let input = k.claimed_input(F, "bot", &l, &a)?.unwrap();
    assert!(input.isolated);
    assert_eq!(
        input.admission.locked.account_scope_fingerprint,
        "old-account"
    );
    assert_eq!(input.text, "old message");
    assert!(
        k.commit_turn_answer(op("early"), "bot", &l, &a, "answer")
            .is_err()
    );
    k.transition_attempt(
        op("start"),
        &child,
        a.version,
        Transition::Running("new-session"),
    )?;
    a.version += 1;
    let msg = k.commit_turn_answer(op("finish"), "bot", &l, &a, "answer")?;
    assert_eq!(
        k.commit_turn_answer(op("finish"), "bot", &l, &a, "answer")?,
        msg
    );
    assert_eq!(k.foreground_head("w", "bot", &l)?.generation, 1);
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM control_operations WHERE method='turn_answer'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM timeline_outbox t JOIN turn_attempts a ON a.timeline_message_id=t.deterministic_message_id WHERE t.payload_json->>'$.replyTo[0]'=a.input_ref"
        ),
        1
    );
    k.erase_workspace(F, false)?;
    assert_eq!(count(&k.db, "SELECT count(*) FROM input_admissions"), 0);
    Ok(())
}

#[test]
fn foreground_claim_orders_equal_timestamps_and_excludes_a_second_owner_slot() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    let first = k.enqueue_input(op("submit-z"), &l, "z", "first")?;
    let second = k.enqueue_input(op("submit-a"), &l, "a", "second")?;
    let claimed = k.claim_next_due_input(op("first"), &l, 500)?.unwrap();
    assert_eq!(claimed.attempt_id, first);
    assert!(k.claim_next_due_input(op("duplicate"), &l, 500)?.is_none());
    k.transition_attempt(
        op("cancel-first"),
        &first,
        claimed.version,
        Transition::Cancelled,
    )?;
    assert_eq!(
        k.claim_next_due_input(op("second"), &l, 500)?
            .unwrap()
            .attempt_id,
        second
    );
    Ok(())
}

#[test]
fn gate_continuation_is_fenced_to_creator_and_never_acks_worker_mail() -> Result<()> {
    for creator in [None, Some("r"), Some("old")] {
        let (_dir, mut k, _l) = fixture()?;
        k.db.execute(
            "INSERT INTO decision_gates VALUES('g','w','m',1,'','[{}]','open',NULL,?,'t','t',1)",
            [creator],
        )?;
        let answers = json!([{"continue":true}]);
        k.answer_decision_gate(op("answer"), "g", 1, &answers)?;
        k.answer_decision_gate(op("answer"), "g", 1, &answers)?;
        assert!(
            k.answer_decision_gate(op("duplicate"), "g", 1, &answers)
                .is_err()
        );
        assert_eq!(count(&k.db, "SELECT revision FROM matters"), 2);
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM matter_activities WHERE kind='decision_answered'"
            ),
            1
        );
        match creator {
            None => {
                assert_eq!(count(&k.db, "SELECT count(*) FROM gate_continuation"), 0);
                assert_eq!(
                    count(
                        &k.db,
                        "SELECT count(*) FROM timeline_outbox WHERE purpose='answered/v2'"
                    ),
                    1
                );
            }
            Some("r") => {
                assert!(k.claim_gate(op("wrong"), "other", "g", 200).is_err());
                let lease = k.claim_gate(op("lease"), "bot", "g", 200)?.unwrap();
                assert!(
                    k.claim_gate(op("duplicate-lease"), "bot", "g", 200)
                        .is_err()
                );
                let id = k.finish_gate_turn(op("finish"), &lease, Some("summary"))?;
                assert_eq!(
                    id,
                    k.finish_gate_turn(op("finish"), &lease, Some("summary"))?
                );
                assert_eq!(
                    count(
                        &k.db,
                        "SELECT count(*) FROM timeline_outbox WHERE purpose='reply/v2'"
                    ),
                    1
                );
            }
            _ => {
                assert_eq!(
                    count(
                        &k.db,
                        "SELECT count(*) FROM gate_continuation WHERE state='unknown'"
                    ),
                    1
                );
                assert!(k.claim_gate(op("stale"), "bot", "g", 200).is_err());
                assert_eq!(count(&k.db, "SELECT count(*) FROM timeline_outbox"), 0);
            }
        }
        assert_eq!(count(&k.db, "SELECT count(*) FROM worker_mailbox"), 0);
    }
    Ok(())
}

#[test]
fn dormant_foreground_admission_is_atomic_and_cannot_claim_a_lease() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    let submit = |k: &mut MatterKernelV10, input: &str, generation: i64| {
        k.admit_foreground(ForegroundSubmission {
            workspace: "w",
            bot: "bot",
            logical: &l,
            generation,
            input,
            text: "answer",
            question: Some("q"),
            admission: None,
            now: 101,
        })
    };
    let before = k.workspace_writer_state("w")?.unwrap();
    let root = submit(&mut k, "i", 0)?;
    assert_eq!(submit(&mut k, "i", 0)?, root);
    assert!(matches!(submit(&mut k, "dup", 0), Err(Error::Conflict)));
    assert!(matches!(submit(&mut k, "stale", 1), Err(Error::Fenced)));
    let after = k.workspace_writer_state("w")?.unwrap();
    assert_eq!(
        (before.owner, before.generation, before.lease_until),
        (after.owner, after.generation, after.lease_until)
    );
    assert_eq!(
        k.foreground_answer("w", "bot", &l, "q")?.as_deref(),
        Some("i")
    );
    assert!(k.foreground_answer("w", "other", &l, "q")?.is_none());
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM turn_attempts WHERE state='queued'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM timeline_outbox WHERE state='pending'"
        ),
        1
    );
    assert_eq!(count(&k.db, "SELECT count(*) FROM message_index"), 0);
    assert_eq!(count(&k.db, "SELECT count(*) FROM worker_mailbox"), 0);
    assert_eq!(count(&k.db, "SELECT revision FROM matters"), 1);
    k.db.execute("UPDATE workspace_writer SET mode='paused'", [])?;
    assert!(matches!(submit(&mut k, "i", 0), Err(Error::Fenced)));
    k.db.execute("UPDATE workspace_writer SET mode='active'", [])?;
    k.erase_workspace(F, true)?;
    assert_eq!(count(&k.db, "SELECT count(*) FROM foreground_answers"), 0);
    Ok(())
}

#[test]
fn foreground_execution_is_private_fenced_and_scrubbed() -> Result<()> {
    use peer_protocol::memory::{MemoryRef, MemoryRevision, MemoryScopeKey};
    let home = tempfile::tempdir()?;
    let mut k = MatterKernelV10::open_live(home.path())?;
    let l = k.initialize_workspace(F, 10000, "bot")?;
    let admission = test_admission();
    let attempt = k.admit_foreground(ForegroundSubmission {
        workspace: "w",
        bot: "bot",
        logical: &l,
        generation: 0,
        input: "in",
        text: "hello",
        question: None,
        admission: Some(&admission),
        now: F.now,
    })?;
    let a = k.claim_next_due_input(op("claim"), &l, 200)?.unwrap();
    k.transition_attempt(op("run"), &attempt, a.version, Transition::Running("t"))?;
    let c = ForegroundExecution {
        fence: F,
        bot: "bot",
        logical: &l,
        generation: 0,
        attempt: &attempt,
        turn: "t",
        lease_generation: a.lease_generation,
    };
    let record =
        json!({"kind":"direct_tool_step","turnId":"t","id":"r","directHandoff":"private-canary"});
    let reference = MemoryRef {
        scope_key: MemoryScopeKey::project("w").unwrap(),
        id: "topic-1".into(),
        revision: MemoryRevision::from_bytes(b"v1"),
    };
    let refs = std::slice::from_ref(&reference);
    for bad in [
        ForegroundExecution { bot: "other", ..c },
        ForegroundExecution { generation: 1, ..c },
        ForegroundExecution { turn: "other", ..c },
        ForegroundExecution {
            fence: Fence { now: 201, ..F },
            ..c
        },
    ] {
        assert!(k.record_foreground_execution(bad, &record, refs).is_err());
        assert!(k.foreground_execution(bad, "r").is_err());
        assert!(k.heartbeat_foreground(bad).is_err());
    }
    for _ in 0..2 {
        k.record_foreground_execution(c, &record, refs)?;
    }
    k.heartbeat_foreground(c)?;
    assert_eq!(
        k.db.query_row(
            "SELECT lease_until FROM turn_attempts WHERE attempt_id=?",
            [&attempt],
            |r| r.get::<_, i64>(0)
        )?,
        F.now + 120_000
    );
    assert_eq!(k.foreground_execution(c, "r")?, Some(record.clone()));
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM timeline_outbox WHERE payload_json LIKE '%private-canary%'"
        ),
        0
    );
    assert!(matches!(k.erase_workspace(F, false), Err(Error::Unknown)));
    let store = MatterStore::new(home.path());
    assert!(
        store
            .erase_memory(&reference.scope_key, &reference.id)
            .unwrap()
            .covered
    );
    assert!(k.foreground_execution(c, "r").is_err());
    assert!(k.record_foreground_execution(c, &record, refs).is_err());
    assert!(k.record_foreground_execution(c, &record, &[]).is_err());
    k.erase_workspace(F, true)?;
    assert_eq!(
        count(&k.db, "SELECT count(*) FROM foreground_execution_records"),
        0
    );
    Ok(())
}

#[test]
fn racing_initial_open_shares_one_schema_and_excludes_offline_installer() -> Result<()> {
    let home = tempfile::tempdir()?;
    let ready = std::sync::Barrier::new(8);
    let opened = std::thread::scope(|scope| {
        let tasks = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    ready.wait();
                    MatterKernelV10::service_guard(home.path())
                })
            })
            .collect::<Vec<_>>();
        tasks
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Result<Vec<_>>>()
    })?;
    let root = home.path().join("project-runtime");
    assert!(cutover::Cutover::acquire(&root).is_err());
    drop(opened);
    let _exclusive = cutover::Cutover::acquire(&root)?;
    assert!(MatterKernelV10::open_live(home.path()).is_err());
    Ok(())
}

fn test_admission() -> InputAdmission {
    use peer_protocol::runtime_harness::{LockedConversationRuntime, RuntimeBinding, RuntimeKind};
    InputAdmission {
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
    }
}
#[test]
fn sealed_foreground_reply_has_one_effect_and_one_terminal_record() -> Result<()> {
    for crash in [false, true] {
        let home = tempfile::tempdir()?;
        let mut k = MatterKernelV10::open_live(home.path())?;
        let l = k.initialize_workspace(F, 10000, "bot")?;
        let attempt = k.admit_foreground(ForegroundSubmission {
            workspace: "w",
            bot: "bot",
            logical: &l,
            generation: 0,
            input: "in",
            text: "hello",
            question: None,
            admission: Some(&test_admission()),
            now: F.now,
        })?;
        assert!(k.commit_next_timeline_item(F, &l)?.is_some());
        let mut a = k.claim_next_due_input(op("claim"), &l, 200)?.unwrap();
        k.transition_attempt(op("running"), &attempt, a.version, Transition::Running("t"))?;
        a.version += 1;
        let c = ForegroundExecution {
            fence: F,
            bot: "bot",
            logical: &l,
            generation: 0,
            attempt: &attempt,
            turn: "t",
            lease_generation: a.lease_generation,
        };
        k.check_foreground_tool(c)?;
        let reply = json!({"kind":"agent_reply","role":"assistant","content":"visible","cards":[{"kind":"question"}]});
        assert_eq!(k.sealed_attempt_version(F, &l, &a)?, None);
        let mid = k.seal_foreground_reply(c, &reply)?;
        assert_eq!(k.sealed_attempt_version(F, &l, &a)?, Some(a.version + 1));
        drop(k);
        let mut k = MatterKernelV10::open_live(home.path())?;
        assert!(k.check_foreground_tool(c).is_err());
        assert!(k.seal_foreground_reply(c, &reply).is_err());
        a.version += 1;
        assert!(k.claimed_input(F, "bot", &l, &a)?.is_none());
        assert!(
            k.commit_turn_answer(op("duplicate"), "bot", &l, &a, "late")
                .is_err()
        );
        assert!(
            k.transition_attempt(op("cancel"), &attempt, a.version, Transition::Cancelled)
                .is_err()
        );
        assert!(
            k.transition_attempt(op("bypass"), &attempt, a.version, Transition::Answered)
                .is_err()
        );
        let step = json!({"id":"late","turnId":"t","kind":"direct_tool_step"});
        assert!(k.record_foreground_execution(c, &step, &[]).is_err());
        assert!(k.finish_foreground_reply(c, &step, &[]).is_err());
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM turn_attempts WHERE state='running' AND lease_owner IS NOT NULL"
            ),
            1
        );
        let terminal = json!({"id":"final","turnId":"t","kind":"agent_turn","content":""});
        if crash {
            let later = Fence { now: 400, ..F };
            let op = |key| Operation { fence: later, key };
            assert_eq!(k.reclaim_expired_leases_batch(op("expire"), 10)?.inputs, 1);
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM turn_attempts WHERE state='effect_unknown' AND failure_stage='lease_recovery' AND failure_cause_code='LEASE_EXPIRED' AND user_safe_message IS NOT NULL AND diagnostic_json IS NOT NULL"
                ),
                1
            );
            assert!(k.claim_next_due_input(op("no-replay"), &l, 500)?.is_none());
            let snap = k.read_bot_projection_snapshot("w", "bot", &l, None, 32)?;
            let row = &snap.attempts[0];
            assert_eq!(row.state, "effect_unknown");
            assert!(
                row.diagnostic_json
                    .as_deref()
                    .unwrap()
                    .contains("LEASE_EXPIRED")
            );
            assert!(k.indexed_answer("w", "bot", &l, row)?.is_none());
            let proof = || Reconciliation {
                operation_ref: &row.idempotency_key,
                evidence_ref: &mid,
                effect_confirmed: true,
            };
            assert!(
                k.reconcile_effect_unknown(
                    op("early"),
                    &attempt,
                    row.version,
                    Transition::Answered,
                    proof()
                )
                .is_err()
            );
            k.commit_next_timeline_item(later, &l)?;
            k.commit_next_timeline_item(later, &l)?;
            assert_eq!(k.indexed_answer("w", "bot", &l, row)?, Some(mid.clone()));
            k.reconcile_effect_unknown(
                op("recover"),
                &attempt,
                row.version,
                Transition::Answered,
                proof(),
            )?;
        } else {
            k.finish_foreground_reply(c, &terminal, &[])?;
        }
        assert!(k.finish_foreground_reply(c, &terminal, &[]).is_err());
        assert_eq!(
            count(&k.db, "SELECT count(*) FROM foreground_execution_records"),
            i64::from(!crash)
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM turn_attempts WHERE state='answered' AND lease_owner IS NULL AND lease_until IS NULL"
            ),
            1
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM timeline_outbox WHERE purpose='answer' AND payload_json->>'$.message.cards[0].kind'='question'"
            ),
            1
        );
    }
    Ok(())
}

#[test]
fn native_closure_rejects_second_dispatch_and_missing_stop_proof() -> Result<()> {
    for case in ["second", "missing_stop"] {
        exercise_native_closure(case)?;
    }
    Ok(())
}

#[test]
fn interrupted_only_unreceipted_write_keeps_effect_unknown() -> Result<()> {
    for case in ["write", "missing_evidence", "readonly", "pending_write"] {
        exercise_native_closure(case)?;
    }
    Ok(())
}

#[test]
fn suspended_requires_closed_readonly_slice_and_intact_checkpoint() -> Result<()> {
    for case in [
        "slice_stop_write",
        "slice_stop_missing",
        "slice_stop_ok",
        "slice_child_missing",
        "slice_write",
        "slice_no_evidence",
        "slice_corrupt",
        "slice_missing",
        "slice_same_turn",
        "slice_cancel",
        "slice_open",
    ] {
        exercise_native_closure(case)?;
    }
    Ok(())
}

#[test]
fn borrowed_child_proof_failure_commits_diagnosis_before_return() -> Result<()> {
    exercise_native_closure("slice_child_loan")
}

fn exercise_native_closure(case: &str) -> Result<()> {
    use peer_protocol::{
        ConversationDispatchPhase, ConversationPendingTool, NativeProcessRecorder,
    };
    {
        let second = case == "second";
        let home = tempfile::tempdir()?;
        let mut k = MatterKernelV10::open_live(home.path())?;
        let now = chrono::Utc::now().timestamp_millis();
        let f = Fence { now, ..F };
        let op = |key| Operation { fence: f, key };
        let l = k.initialize_workspace(f, now + 60000, "bot")?;
        let id = k.admit_foreground(ForegroundSubmission {
            workspace: "w",
            bot: "bot",
            logical: &l,
            generation: 0,
            input: "in",
            text: "hello",
            question: None,
            admission: Some(&test_admission()),
            now,
        })?;
        let claim = k
            .claim_next_due_input(op("claim"), &l, now + 30000)?
            .unwrap();
        k.transition_attempt(op("start"), &id, claim.version, Transition::Running("turn"))?;
        let c = ForegroundExecution {
            fence: f,
            bot: "bot",
            logical: &l,
            generation: 0,
            attempt: &id,
            turn: "turn",
            lease_generation: claim.lease_generation,
        };
        let session = ForegroundSession::new(home.path(), c)?;
        session
            .bind(
                "w",
                &l,
                "turn",
                &json!({"workspaceId":"w","role":"project_agent","mode":"project_agent"}),
            )
            .unwrap();
        let store = crate::ConversationStore::new(home.path()).with_foreground(session.clone());
        let at = "2026-01-01T00:00:00.000Z";
        let recorder = NativeProcessRecorder {
            boot_id: "boot".into(),
            pid: std::process::id(),
            pid_start: "started".into(),
            host_id: "host".into(),
            acquired_at: at.into(),
        };
        let initial = store.read_execution_history(&l).unwrap();
        let (mut token, _) = store
            .claim_project_turn_execution(
                &initial,
                &crate::NewConversationExecution {
                    stream_id: "turn",
                    engine: "peer-native",
                    owner: &recorder,
                    attribution: &json!({"id":"turn","workspaceId":"w","role":"project_agent"}),
                    selected_model: None,
                    at,
                },
                "w",
                "root",
                None,
            )
            .map_err(|_| Error::Fenced)?;
        if case.starts_with("slice_")
            || matches!(
                case,
                "write" | "missing_evidence" | "readonly" | "pending_write"
            )
        {
            if case != "slice_open" {
                store.stop_conversation_admission(&mut token, at).unwrap();
                store
                    .finish_conversation_execution(
                        &mut token,
                        &peer_protocol::ConversationStopObservation {
                            owner: recorder,
                            observed_at: at.into(),
                            runner_idle: true,
                            admission_closed: true,
                            handles_ended: true,
                        },
                        at,
                    )
                    .unwrap();
            }
            if case == "slice_child_loan" {
                let actor = MatterActor::open(home.path()).unwrap();
                let before = actor.snapshot();
                let result = actor.with_kernel(true, |kernel| {
                    kernel.wait_for_children(c, 2, &["worker".into()])
                });
                assert!(matches!(result, Err(Error::Unknown)));
                assert_eq!(actor.current_seq(), before.seq + 1);
                assert_eq!(actor.snapshot().auth_epoch, before.auth_epoch + 1);
                let (state, version, diagnosed): (String, i64, bool) = k.db.query_row(
                    "SELECT state,version,diagnostic_json IS NOT NULL FROM turn_attempts
                     WHERE attempt_id=? AND input_id='in' AND logical_conversation_id=?",
                    params![id, l],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?;
                assert_eq!(state, "failed");
                assert_eq!(version, claim.version + 2);
                assert!(diagnosed);
                assert_eq!(count(&k.db, "SELECT count(*) FROM foreground_children"), 0);
                return Ok(());
            }
            if case == "slice_child_missing" {
                assert!(matches!(
                    k.wait_for_children(c, 2, &["worker".into()]),
                    Err(Error::Unknown)
                ));
                assert_eq!(
                    count(
                        &k.db,
                        "SELECT count(*) FROM turn_attempts WHERE state='failed' AND retryable=1"
                    ),
                    1
                );
                assert_eq!(count(&k.db, "SELECT count(*) FROM foreground_children"), 0);
                assert!(k.handoff_queue("w", "bot", &l)?.blockers.is_empty());
                assert!(k.foreground_retry_target("w", "bot", &l, "in")?.is_some());
                return Ok(());
            }
            if case.starts_with("slice_stop_") {
                let row = json!({"kind":"agent_turn","id":"turn","turnId":"turn","turnKind":"user","userInputs":[claim.input_ref],
                "meta":{"userStopped":true,"diagnosticTiming":{"outcome":"stopped"}},"rounds":[{"toolCalls":[{
                "toolCallId":"tool","capabilityId":if case=="slice_stop_write"{"local.file.write"}else{"local.objective.list"},
                "effectStatus":"success","evidenceRef":if case=="slice_stop_missing"{""}else{"proof"}}]}]});
                k.record_foreground_execution(c, &row, &[])?;
                k.transition_attempt(op("stop"), &id, claim.version + 1, Transition::Stopped(1))?;
                let ok = case == "slice_stop_ok";
                assert_eq!(
                    count(&k.db, "SELECT count(*) FROM foreground_user_stops"),
                    i64::from(ok)
                );
                assert_eq!(
                    count(
                        &k.db,
                        "SELECT count(*) FROM timeline_outbox WHERE purpose='stopped'"
                    ),
                    i64::from(ok)
                );
                assert_eq!(
                    count(
                        &k.db,
                        "SELECT count(*) FROM turn_attempts WHERE state='failed' AND retryable=1"
                    ),
                    i64::from(!ok)
                );
                // Neither a user stop nor a broken slice proves an unsent
                // input. A separate input is still admissible.
                let replay = k.retry_attempt(op("explicit"), &id, claim.version + 2);
                assert!(matches!(replay, Err(Error::Fenced)), "{case}: {replay:?}");
                assert_eq!(count(&k.db, "SELECT count(*) FROM turn_attempts"), 1);
                let next = k.admit_foreground(ForegroundSubmission {
                    workspace: "w", bot: "bot", logical: &l, generation: 0,
                    input: "new-message", text: "next", question: None,
                    admission: Some(&test_admission()), now,
                })?;
                assert_ne!(next, id);
                assert_eq!(count(&k.db, "SELECT count(*) FROM turn_attempts WHERE parent_attempt_id IS NOT NULL"), 0);
                return Ok(());
            }
            if case.starts_with("slice_") {
                let row = json!({"kind":"agent_turn","id":"turn","turnId":"turn","turnKind":"user","meta":{"yieldCount":1,"diagnosticTiming":{"outcome":"yielded"}},"providerCheckpoint":{"messages":["private"]},"rounds":[{"toolCalls":[{
                    "toolCallId":"tool","capabilityId":if case=="slice_write"{"local.file.write"}else{"local.file.list"},
                    "effectStatus":"success","evidenceRef":if case=="slice_no_evidence"{""}else{"proof"}
                }]}]});
                k.record_foreground_execution(c, &row, &[])?;
                k.transition_attempt(op("yield"), &id, claim.version + 1, Transition::Suspend(1))?;
                if matches!(case, "slice_write" | "slice_no_evidence" | "slice_open") {
                    assert_eq!(
                        count(
                            &k.db,
                            "SELECT count(*) FROM turn_attempts WHERE state='failed' AND retryable=1"
                        ),
                        1,
                        "{case}"
                    );
                    return Ok(());
                }
                assert_eq!(
                    k.handoff_queue("w", "bot", &l)?.blockers,
                    vec!["active_run"]
                );
                assert!(k.erase_workspace(f, false).is_err());
                if case == "slice_cancel" {
                    assert_eq!(k.cancel_suspended(f, &l, "turn")?.as_deref(), Some("turn"));
                    assert!(
                        k.retry_attempt(op("invalid"), &id, claim.version + 3)
                            .is_err()
                    );
                    assert!(
                        k.claim_next_due_input(op("next"), &l, now + 40000)?
                            .is_none()
                    );
                    return Ok(());
                }
                if case == "slice_missing" {
                    k.db.execute("UPDATE foreground_execution_records SET record_json=NULL WHERE record_id='turn'",[])?;
                }
                if case == "slice_corrupt" {
                    k.db.execute("UPDATE foreground_execution_records SET record_json='{}' WHERE record_id='turn'",[])?;
                }
                let next = k
                    .claim_next_due_input(op("next"), &l, now + 40000)?
                    .unwrap();
                assert_eq!(next.lease_generation, claim.lease_generation + 1);
                k.transition_attempt(
                    op("slice-start"),
                    &id,
                    next.version,
                    Transition::Running(if case == "slice_same_turn" {
                        "turn"
                    } else {
                        "next"
                    }),
                )?;
                assert_eq!(
                    count(
                        &k.db,
                        if case == "slice_same_turn" {
                            "SELECT count(*) FROM turn_attempts WHERE state='failed' AND retryable=1"
                        } else {
                            "SELECT count(*) FROM turn_attempts WHERE state='effect_unknown' AND retryable=0"
                        }
                    ),
                    1,
                    "{case}"
                );
                return Ok(());
            }
            let row = json!({"kind":"agent_turn","id":"turn","turnId":"turn","turnKind":"user","meta":{"streamInterrupted":true,"diagnosticTiming":{"outcome":"error"}},"rounds":[{"toolCalls":[{
              "toolCallId":"tool","capabilityId":if matches!(case,"write"|"pending_write"){"local.file.write"}else{"local.file.read"},
              "effectStatus":if case=="pending_write"{"unknown"}else{"success"},"evidenceRef":if case=="missing_evidence"{""}else{"evidence"}
            }]}]});
            k.record_foreground_execution(c, &row, &[])?;
            let fail = FailureFacts::new(FailureStage::ModelLoad, CauseCode::Unknown)
                .bind(
                    FailureSubjectV1::Attempt {
                        attempt_id: id.clone(),
                    },
                    None,
                    true,
                    true,
                )
                .unwrap();
            k.transition_attempt(
                op("interrupted"),
                &id,
                claim.version + 1,
                Transition::Interrupted(&fail, 1),
            )?;
            let (state, retry): (String, bool) = k.db.query_row(
                "SELECT state,retryable FROM turn_attempts WHERE attempt_id=?",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            assert_eq!(
                state,
                if case != "pending_write" {
                    "failed"
                } else {
                    "effect_unknown"
                }
            );
            assert_eq!(retry, case != "pending_write");
            return Ok(());
        }
        let tool = ConversationPendingTool {
            tool_call_id: "reply".into(),
            dispatch_id: "dispatch".into(),
            message_id: "m".into(),
            capability_id: "local.delegation.post_reply".into(),
            args_digest: "a".repeat(64),
            phase: ConversationDispatchPhase::Prepared,
            declared_scopes: vec![],
            admission: None,
            native_process: None,
        };
        if !second {
            store
                .prepare_conversation_tool(&mut token, &tool, at, None)
                .unwrap();
            store
                .dispatch_conversation_tool(&mut token, "reply", at, None)
                .unwrap();
        }
        k.seal_foreground_reply(
            c,
            &json!({"role":"assistant","kind":"agent_reply","content":"only once"}),
        )?;
        if second {
            assert!(
                store
                    .prepare_conversation_tool(&mut token, &tool, at, None)
                    .is_err()
            );
        }
        let terminal = json!({"id":"turn","turnId":"turn","kind":"agent_turn","content":""});
        assert!(k.finish_native_reply(c, &session, &terminal, &[]).is_err());
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM turn_attempts WHERE state='effect_unknown' AND lease_owner IS NULL"
            ),
            1
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM timeline_outbox WHERE purpose='answer'"
            ),
            1
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM foreground_execution_state WHERE phase='unknown'"
            ),
            1
        );
        assert_eq!(
            count(&k.db, "SELECT count(*) FROM foreground_execution_records"),
            0
        );
        assert!(k.erase_workspace(f, false).is_err());
        let maintenance = MaintenanceWriter::open_live(home.path())?;
        for table in [
            "foreground_execution_state",
            "foreground_execution_records",
            "foreground_artifacts",
        ] {
            assert!(
                maintenance
                    .0
                    .prepare(&format!("SELECT * FROM {table}"))
                    .is_err()
            );
            assert!(
                maintenance
                    .0
                    .execute(&format!("DELETE FROM {table}"), [])
                    .is_err()
            );
        }
    }
    Ok(())
}

#[test]
fn handoff_queue_requires_exact_snapshot_and_cancels_only_ordinary_inputs() -> Result<()> {
    let a = test_admission();
    let target = FrozenRuntime {
        locked: a.locked,
        binding: a.binding,
        pack: Some(peer_protocol::runtime_harness::ContextHandoffPack {
            pack_version: 1,
            source_runtime_instance_id: "source".into(),
            source_runtime_kind: None,
            source_attempt_id: None,
            matter_id: None,
            current_goal: "keep history".into(),
            decisions: vec![],
            touched_files: vec![],
            file_revisions: Default::default(),
            recent_turns_summary: String::new(),
            open_questions: vec![],
            source_links: vec![],
        }),
    };
    for kind in [
        "ordinary",
        "arrival",
        "changed",
        "generation",
        "matter_input",
        "question_answer",
        "answerTo",
        "retry_input",
        "preparing",
        "running",
        "parked",
        "effect_unknown",
    ] {
        let (_d, mut k, l) = fixture()?;
        let first = k.enqueue_input(op("one"), &l, "one", "first")?;
        let mut snapshot = k.handoff_queue("w", "bot", &l)?;
        assert_eq!(snapshot.discardable, vec![(first, 1)]);
        match kind {
            "generation" => snapshot.generation += 1,
            "changed" => {
                k.db.execute("UPDATE turn_attempts SET version=version+1", [])?;
            }
            "arrival" | "ordinary" => {
                k.enqueue_input(op("two"), &l, "two", "second")?;
            }
            "matter_input" => {
                k.enqueue_admitted_input(
                    op("bound"),
                    &l,
                    "two",
                    "command",
                    Some(TaskInput {
                        surface: "tui",
                        bot: "bot",
                        matter: "m",
                        expected_version: None,
                    }),
                    Some(&test_admission()),
                )?;
            }
            "question_answer" | "answerTo" => {
                k.admit_foreground_message(ForegroundSubmission{workspace:"w",bot:"bot",logical:&l,generation:0,input:"two",text:"yes",question:(kind=="question_answer").then_some("q"),admission:Some(&test_admission()),now:F.now},Some(&json!({"kind":"user_input","role":"user","inputId":"two","content":"yes","answerTo":if kind=="answerTo"{Some("question")}else{None}})))?;
            }
            "retry_input" => {
                let parent = k.enqueue_admitted_input(
                    op("two"),
                    &l,
                    "two",
                    "second",
                    None,
                    Some(&test_admission()),
                )?;
                k.db.execute("UPDATE turn_attempts SET state='failed',failure_stage='load',failure_cause_code='model',user_safe_message='failed',retryable=1 WHERE attempt_id=?",[&parent])?;
                k.retry_attempt(op("retry"), &parent, 1)?;
            }
            state => {
                let id = k.enqueue_input(op("two"), &l, "two", "second")?;
                k.db.execute(
                    "UPDATE turn_attempts SET state=? WHERE attempt_id=?",
                    params![state, id],
                )?;
            }
        }
        if !matches!(kind, "arrival" | "changed" | "generation") {
            snapshot = k.handoff_queue("w", "bot", &l)?;
            if kind != "ordinary" {
                assert_eq!(
                    snapshot.blockers,
                    vec![match kind {
                        "answerTo" => "question_answer",
                        "preparing" | "running" | "parked" => "active_run",
                        "effect_unknown" => "unknown_outcome",
                        other => other,
                    }]
                );
            }
        }
        let result = k.commit_handoff(op("handoff"), "bot", &l, "digest", &target, &snapshot);
        if kind == "ordinary" {
            assert_eq!(result?.generation, 1);
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM turn_attempts WHERE state='cancelled'"
                ),
                2
            );
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM timeline_outbox WHERE entity_kind='input'"
                ),
                2
            );
            assert_eq!(count(&k.db, "SELECT count(*) FROM input_admissions"), 2);
            let mut admission = test_admission();
            admission.generation = 1;
            for (index, input) in ["first", "second"].iter().enumerate() {
                let attempt = k.admit_foreground(ForegroundSubmission {
                    workspace: "w",
                    bot: "bot",
                    logical: &l,
                    generation: 1,
                    input,
                    text: "next",
                    question: None,
                    admission: Some(&admission),
                    now: F.now,
                })?;
                let claim = k
                    .claim_next_due_input(op(&format!("claim-{index}")), &l, 200)?
                    .unwrap();
                assert_eq!(claim.attempt_id, attempt);
                k.transition_attempt(
                    op(&format!("start-{index}")),
                    &attempt,
                    claim.version,
                    Transition::Running(input),
                )?;
                let c = ForegroundExecution {
                    fence: F,
                    bot: "bot",
                    logical: &l,
                    generation: 1,
                    attempt: &attempt,
                    turn: input,
                    lease_generation: claim.lease_generation,
                };
                assert_eq!(k.first_handoff_pack(c)?.is_some(), index == 0);
                assert!(
                    k.first_handoff_pack(ForegroundExecution { generation: 0, ..c })
                        .is_err()
                );
                k.transition_attempt(
                    op(&format!("cancel-{index}")),
                    &attempt,
                    claim.version + 1,
                    Transition::Cancelled,
                )?;
                assert!(k.first_handoff_pack(c).is_err());
            }
        } else {
            assert!(matches!(result, Err(Error::Conflict)), "{kind}: {result:?}");
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM turn_attempts WHERE state='cancelled'"
                ),
                0
            );
            assert_eq!(k.foreground_head("w", "bot", &l)?.generation, 0);
        }
    }
    Ok(())
}

#[test]
fn background_admission_is_private_idempotent_and_fenced() -> Result<()> {
    for silent in [true, false] {
        let home = tempfile::tempdir()?;
        let mut k = MatterKernelV10::open_live(home.path())?;
        let l = k.initialize_workspace(F, 10000, "bot")?;
        let events = ["inbox:1".to_owned(), "bus:2".to_owned()];
        assert!(k.admit_background(F, "bot", &l, 1, &events).is_err());
        let BackgroundClaim::New { attempt, turn } =
            k.admit_background(F, "bot", &l, 0, &events)?
        else {
            panic!()
        };
        let c = ForegroundExecution {
            fence: F,
            bot: "bot",
            logical: &l,
            generation: 0,
            attempt: &attempt,
            turn: &turn,
            lease_generation: 1,
        };
        k.heartbeat_foreground(c)?;
        assert!(
            k.check_foreground_tool(ForegroundExecution {
                lease_generation: 2,
                ..c
            })
            .is_err()
        );
        assert!(k.admit_background(F, "bot", &l, 0, &events).is_err());
        assert!(k.claim_next_due_input(op("claim"), &l, 200)?.is_none());
        let rev = [events[1].clone(), events[0].clone()];
        if silent {
            k.record_foreground_execution(c,&json!({"id":turn,"turnId":turn,"kind":"agent_turn","quietSummary":{"title":"silent"},"rounds":["private"]}),&[])?;
            k.end_background(c, BackgroundEnd::Silent)?;
            assert!(matches!(
                k.admit_background(F, "bot", &l, 0, &rev)?,
                BackgroundClaim::Completed { message: None, .. }
            ));
            let summaries = k.quiet_background_turns("w", "bot", &l)?;
            assert_eq!(summaries.len(), 1);
            assert!(summaries[0].get("rounds").is_none());
        } else {
            assert!(matches!(
                k.end_background(c, BackgroundEnd::Unknown),
                Err(Error::Unknown)
            ));
            assert!(matches!(
                k.admit_background(F, "bot", &l, 0, &rev),
                Err(Error::Unknown)
            ));
            assert!(k.erase_workspace(F, false).is_err());
        }
        assert!(k.check_foreground_tool(c).is_err());
        for t in ["input_admissions", "timeline_outbox", "foreground_answers"] {
            assert_eq!(count(&k.db, &format!("SELECT count(*) FROM {t}")), 0);
        }
        let maintenance = MaintenanceWriter::open_live(home.path())?;
        for table in [
            "foreground_user_stops",
            "foreground_children",
            "child_replies",
        ] {
            assert!(
                maintenance
                    .0
                    .prepare(&format!("SELECT * FROM {table}"))
                    .is_err()
            );
        }
        assert!(
            maintenance
                .0
                .prepare("SELECT * FROM background_admissions")
                .is_err()
        );
        k.db.execute("UPDATE workspace_writer SET mode='paused'", [])?;
        assert!(
            k.admit_background(F, "bot", &l, 0, &["other".into()])
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn background_digest_replay_keeps_original_timestamp_and_anchor() -> Result<()> {
    let home = tempfile::tempdir()?;
    let mut k = MatterKernelV10::open_live(home.path())?;
    let l = k.initialize_workspace(F, 10000, "bot")?;
    let mut msg = json!({"id":"digest:w:2026-11-20","role":"assistant","kind":"agent_reply","content":"summary","meta":{"surfacing":"digest","digestDate":"2026-11-20"},"createdAt":"2026-11-20T09:05:00Z"});
    let first = k.enqueue_digest(F, "bot", &l, &msg)?;
    msg["createdAt"] = json!("2026-11-20T09:10:00Z");
    assert_eq!(first, k.enqueue_digest(F, "bot", &l, &msg)?);
    assert_eq!(first["id"], k.commit_next_timeline_item(F, &l)?.unwrap());
    msg["content"] = json!("conflict");
    assert!(matches!(
        k.enqueue_digest(F, "bot", &l, &msg),
        Err(Error::OperationConflict)
    ));
    assert_eq!(count(&k.db, "SELECT count(*) FROM timeline_outbox"), 1);
    Ok(())
}

#[test]
fn foreground_resume_requires_both_matching_private_receipts() -> Result<()> {
    use peer_protocol::runtime_harness::RuntimeKind;
    for case in [
        "legacy",
        "matching",
        "missing",
        "wrong_session",
        "different_account",
        "not_completed",
        "tampered",
        "failed",
    ] {
        let dir = tempfile::tempdir()?;
        let mut k = MatterKernelV10::open_live(dir.path())?;
        let l = k.initialize_workspace(F, 10000, "bot")?;
        let mut admission = test_admission();
        admission.locked.kind = RuntimeKind::Codex;
        admission.locked.manifest_id = "codex".into();
        admission.binding.kind = RuntimeKind::Codex;
        admission.binding.instance_id = Some("original".into());
        for input in ["one", "two"] {
            let attempt = k.admit_foreground(ForegroundSubmission {
                workspace: "w",
                bot: "bot",
                logical: &l,
                generation: 0,
                input,
                text: "hello",
                question: None,
                admission: Some(&admission),
                now: F.now,
            })?;
            let mut a = k
                .claim_next_due_input(op(&format!("claim-{input}")), &l, 200)?
                .unwrap();
            k.transition_attempt(
                op(&format!("run-{input}")),
                &attempt,
                a.version,
                Transition::Running(input),
            )?;
            a.version += 1;
            let c = ForegroundExecution {
                fence: F,
                bot: "bot",
                logical: &l,
                generation: 0,
                attempt: &attempt,
                turn: input,
                lease_generation: a.lease_generation,
            };
            if input == "two" {
                assert_eq!(
                    k.previous_foreground_session(c)?.map(|(_, s)| s),
                    (case == "matching").then(|| "session".to_owned()),
                    "{case}"
                );
                continue;
            }
            let identity = json!({"controlFingerprint":if case=="legacy"{None}else{Some("current")},"runRuntimeKind":"codex","runtimeInstanceId":"original","manifestId":"codex","instanceConfigFingerprint":if case=="different_account"{"other"}else{"old-account"},"runId":input,"turnId":input,"attemptId":input});
            for (phase, status) in [
                ("dispatch", "dispatched"),
                (
                    "terminal",
                    if case == "not_completed" {
                        "failed"
                    } else {
                        "completed"
                    },
                ),
            ] {
                if case == "missing" && phase == "terminal" {
                    continue;
                }
                let session = if case == "wrong_session" && phase == "terminal" {
                    "other"
                } else {
                    "session"
                };
                k.record_foreground_transport(c,&json!({"kind":"direct_tool_step","turnId":input,"id":phase,"runtimeIdentity":identity,"runtimeProtocol":{"phase":phase,"sessionId":session,"status":status}}))?;
            }
            if case == "tampered" {
                k.db.execute(
                    "UPDATE foreground_execution_records SET digest=lower(hex(randomblob(32)))",
                    [],
                )?;
            }
            if case == "failed" {
                k.transition_attempt(op("stop"), &attempt, a.version, Transition::Cancelled)?;
            } else {
                k.commit_turn_answer(op("answered"), "bot", &l, &a, "done")?;
            }
        }
    }
    Ok(())
}

#[test]
fn rejected_background_without_stopped_recorder_stays_unknown() -> Result<()> {
    let home = tempfile::tempdir()?;
    let mut k = MatterKernelV10::open_live(home.path())?;
    let l = k.initialize_workspace(F, 10000, "bot")?;
    let events = ["wake:failure".to_owned()];
    let BackgroundClaim::New { attempt, turn } = k.admit_background(F, "bot", &l, 0, &events)?
    else {
        panic!()
    };
    let c = ForegroundExecution {
        fence: F,
        bot: "bot",
        logical: &l,
        generation: 0,
        attempt: &attempt,
        turn: &turn,
        lease_generation: 1,
    };
    k.record_foreground_execution(
        c,
        &json!({"id":turn,"turnId":turn,"kind":"agent_turn","turnKind":"wake",
        "meta":{"diagnosticTiming":{"outcome":"error"},"modelRejected":true},"rounds":[]}),
        &[],
    )?;
    assert!(matches!(
        k.end_background(c, BackgroundEnd::Rejected { tool_count: 0 }),
        Err(Error::Unknown)
    ));
    assert!(matches!(
        k.claim_background(F, "bot", &l, 0, &events, &hash(b"fixture"), Some(&turn)),
        Err(Error::Unknown)
    ));
    assert!(k.claim_next_due_input(op("claim"), &l, 200)?.is_none());
    assert!(k.erase_workspace(F, false).is_err());
    Ok(())
}

#[test]
fn review_leases_freeze_execution_and_fence_unknown() -> Result<()> {
    for outcome in ["passed", "infra_unavailable", "expired", "blocked"] {
        let (_home, mut k, _) = fixture()?;
        let result = k.settle_run(op("settled"), R, evidence("stable"))?;
        let mut review = json!({"revision":"candidate","deterministic_gate":{"state":if outcome=="blocked" {"blocked"}else{"passed"}}});
        k.record_verification(
            op("initial"),
            Run { version: 2, ..R },
            &result,
            1,
            if outcome == "blocked" {
                "blocked"
            } else {
                "pending"
            },
            &review,
        )?;
        let identity = |k: &MatterKernelV10| {
            k.db.query_row("SELECT json_array(t.result_id,t.run_id,t.evidence_digest,t.ended_at,t.finalization_status,a.version,a.state,a.epoch,a.attempt_no) FROM matter_results t JOIN matter_runs a USING(run_id)",[],|r|r.get::<_,String>(0))
        };
        let frozen = identity(&k)?;
        let request = |expected| ReviewRequest {
            bot: "bot",
            matter: "m",
            session: "s",
            epoch: 0,
            attempt: 1,
            expected,
            revision: "candidate",
            request_digest: "same",
            verifier: "v",
        };
        assert!(k.begin_review(op("stale"), request(1), 500).is_err());
        let claim = k.begin_review(op("verify"), request(2), 500);
        if outcome == "blocked" {
            assert!(claim.is_err());
            assert_eq!(count(&k.db, "SELECT count(*) FROM review_leases"), 0);
            continue;
        }
        assert!(matches!(claim?, ReviewClaim::Started));
        assert!(k.begin_review(op("second"), request(2), 500).is_err());
        assert!(k.erase_workspace(F, false).is_err());
        if outcome == "expired" {
            k.expire_review(Fence { now: 501, ..F }, "v")?;
            assert!(matches!(
                k.begin_review(op("verify"), request(2), 600),
                Err(Error::Unknown)
            ));
            assert!(k.erase_workspace(F, false).is_err());
        } else {
            let timeout = outcome == "infra_unavailable";
            review["semantic_verification"] = json!({"state":outcome});
            review["verifierReceipt"] =
                json!({"verifierRunId":"v","error":timeout.then_some("verifier_timeout")});
            let receipt = k.finish_review(op("verify"), "v", outcome, &review)?;
            assert_eq!(receipt["reviewRevision"], 3);
            assert!(
                matches!(k.begin_review(op("verify"),request(2),600)?,ReviewClaim::Replay(v) if v==receipt)
            );
            assert_eq!(count(&k.db, "SELECT count(*) FROM review_history"), 2);
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM timeline_outbox WHERE entity_kind='activity'"
                ),
                i64::from(timeout)
            );
        }
        assert_eq!(identity(&k)?, frozen);
    }
    Ok(())
}

#[test]
fn rejected_retry_binding_commits_one_failure_without_queuing() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    let root = k.enqueue_admitted_input(
        op("submit"),
        &l,
        "in",
        "hello",
        None,
        Some(&test_admission()),
    )?;
    let failure = FailureFacts::new(FailureStage::ModelLoad, CauseCode::Unknown)
        .bind(
            FailureSubjectV1::Attempt {
                attempt_id: root.clone(),
            },
            None,
            true,
            false,
        )
        .unwrap();
    k.transition_attempt(op("fail"), &root, 1, Transition::Failed(&failure))?;
    let child = k.retry_checked(op("retry"), &root, 2, |a| {
        a.locked.account_scope_fingerprint == "new-account"
    })?;
    assert_eq!(
        child,
        k.retry_checked(op("retry"), &root, 2, |_| panic!("duplicate authorization"))?
    );
    assert!(k.db.prepare("SELECT 1 FROM turn_attempts WHERE attempt_id=? AND state='failed' AND retryable=0 AND model_turn_id IS NULL")?.exists([&child])?);
    assert!(
        !k.db
            .prepare("SELECT 1 FROM turn_attempts WHERE state='queued'")?
            .exists([])?
    );
    let receipt = k
        .legacy_retry_receipt("w", "bot", &l, "retry", &root, 2)?
        .unwrap();
    assert_eq!(receipt["attemptId"], child);
    assert_eq!(receipt["causeCode"], json!(CauseCode::BindingInvalid));
    Ok(())
}

#[test]
fn bus_quiet_missing_commit_is_scoped_and_cannot_certify_erasure() -> Result<()> {
    let home = tempfile::tempdir()?;
    let mut k = MatterKernelV10::open_live(home.path())?;
    let f = Fence {
        now: chrono::Utc::now().timestamp_millis(),
        ..F
    };
    let l = k.initialize_workspace(f, f.now + 60_000, "bot")?;
    let failed = |k: &mut MatterKernelV10, f| {
        k.index_bus_quiet(f, "bot", &l, "private", "turn", &["mail".to_owned()])
    };
    assert!(
        failed(
            &mut k,
            Fence {
                generation: f.generation + 1,
                ..f
            }
        )
        .is_err()
    );
    assert!(k.quiet_background_turns("w", "bot", &l)?.is_empty());
    assert!(failed(&mut k, f).is_err());
    assert!(matches!(
        k.quiet_background_turns("w", "bot", &l),
        Err(Error::Unknown)
    ));
    for table in [
        "bus_quiet_sources",
        "timeline_outbox",
        "turn_attempts",
        "input_admissions",
        "worker_mailbox",
    ] {
        assert_eq!(count(&k.db, &format!("SELECT count(*) FROM {table}")), 0);
    }
    assert!(matches!(k.erase_workspace(f, false), Err(Error::Unknown)));
    let receipt = MatterStore::new(home.path())
        .erase_memory(
            &peer_protocol::memory::MemoryScopeKey::project("w").unwrap(),
            "memory",
        )
        .unwrap();
    assert!(!receipt.covered);
    Ok(())
}

#[test]
fn unproven_takeover_and_dispatched_grants_never_requeue() -> Result<()> {
    for phase in ["parked", "resumed", "dispatched"] {
        let (_dir, mut k, l) = fixture()?;
        let attempt = k.enqueue_input(op("submit"), &l, "input", "test")?;
        let a = k.claim_next_due_input(op("claim"), &l, 500)?.unwrap();
        k.transition_attempt(
            op("start"),
            &attempt,
            a.version,
            Transition::Running("turn"),
        )?;
        k.db.execute(
            "INSERT INTO foreground_execution_state VALUES(?,0,1,?,'turn',1,'running','{}')",
            params![l, attempt],
        )?;
        k.db.execute(
            "INSERT INTO foreground_approvals VALUES(?,'turn','call','approval',1,?, ?,1,0)",
            params![attempt, "0".repeat(64), phase],
        )?;
        if phase == "parked" {
            k.db.execute(
                "UPDATE turn_attempts SET state='parked' WHERE attempt_id=?",
                [&attempt],
            )?;
        }
        assert!(
            k.rotate_foreground(op("rotate"), "bot", &l, 0, "rotation", None)
                .is_err()
        );
        assert!(
            k.yield_approvals(Fence {
                owner: "foreign",
                ..F
            })
            .is_err()
        );
        k.acquire_or_renew_workspace_lease("w", "next", Some(F.generation), 11000, 1000)?;
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM turn_attempts WHERE state='effect_unknown' AND retryable=0"
            ),
            1
        );
        assert!(!k.approval_live("w", &l, "turn", "approval", 11000)?);
    }
    Ok(())
}

#[test]
fn deferred_only_after_proven_readonly_background_yield() -> Result<()> {
    use peer_protocol::NativeProcessRecorder;
    for case in ["open", "write", "missing_evidence", "wrong_end", "readonly"] {
        let home = tempfile::tempdir()?;
        let mut k = MatterKernelV10::open_live(home.path())?;
        let now = chrono::Utc::now().timestamp_millis();
        let f = Fence { now, ..F };
        let l = k.initialize_workspace(f, now + 60000, "bot")?;
        let events = ["delivery:revision".to_owned()];
        let BackgroundClaim::New { attempt, turn } =
            k.admit_background(f, "bot", &l, 0, &events)?
        else {
            panic!()
        };
        let c = ForegroundExecution {
            fence: f,
            bot: "bot",
            logical: &l,
            generation: 0,
            attempt: &attempt,
            turn: &turn,
            lease_generation: 1,
        };
        let session = ForegroundSession::new(home.path(), c)?;
        session
            .bind(
                "w",
                &l,
                &turn,
                &json!({"workspaceId":"w","role":"project_agent","mode":"project_agent"}),
            )
            .unwrap();
        let store = crate::ConversationStore::new(home.path()).with_foreground(session.clone());
        let at = "2026-01-01T00:00:00.000Z";
        let recorder = NativeProcessRecorder {
            boot_id: "boot".into(),
            pid: std::process::id(),
            pid_start: "started".into(),
            host_id: "host".into(),
            acquired_at: at.into(),
        };
        let initial = store.read_execution_history(&l).unwrap();
        let (mut token, _) = store
            .claim_project_turn_execution(
                &initial,
                &crate::NewConversationExecution {
                    stream_id: &turn,
                    engine: "peer-native",
                    owner: &recorder,
                    attribution: &json!({"id":&turn,"workspaceId":"w","role":"project_agent"}),
                    selected_model: None,
                    at,
                },
                "w",
                "root",
                None,
            )
            .map_err(|_| Error::Fenced)?;
        if case != "open" {
            store.stop_conversation_admission(&mut token, at).unwrap();
            store
                .finish_conversation_execution(
                    &mut token,
                    &peer_protocol::ConversationStopObservation {
                        owner: recorder,
                        observed_at: at.into(),
                        runner_idle: true,
                        admission_closed: true,
                        handles_ended: true,
                    },
                    at,
                )
                .unwrap();
        }
        let row = json!({"kind":"agent_turn","id":turn,"turnId":turn,"turnKind":"wake",
            "meta":{"yieldCount":1,"diagnosticTiming":{"outcome":if case=="wrong_end"{"done"}else{"yielded"}}},
            "rounds":[{"toolCalls":[{"toolCallId":"tool","capabilityId":if matches!(case,"write"|"pending_write"){"local.file.write"}else{"local.file.read"},
            "effectStatus":if case=="pending_write"{"unknown"}else{"success"},"evidenceRef":if case=="missing_evidence"{""}else{"evidence"}}]}]});
        k.record_foreground_execution(c, &row, &[])?;
        let result = k.end_background(c, BackgroundEnd::Deferred { tool_count: 1 });
        if case != "readonly" {
            assert!(matches!(result, Err(Error::Unknown)), "{case}");
            assert!(k.admit_background(f, "bot", &l, 0, &events).is_err());
            continue;
        }
        result?;
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM turn_attempts WHERE state='deferred' AND diagnostic_json IS NULL AND retryable=0"
            ),
            1
        );
        assert!(
            k.db.execute(
                "UPDATE turn_attempts SET attempt_kind='foreground',input_id='x',input_ref='y'",
                []
            )
            .is_err()
        );
        for (generation, acct, budget) in [
            (1, "fixture", 1),
            (0, "changed", 1),
            (0, "fixture", 0),
            (0, "fixture", 3),
        ] {
            assert!(
                k.claim_inbox_batch(
                    f,
                    "bot",
                    &l,
                    generation,
                    &events,
                    &hash(acct.as_bytes()),
                    None,
                    || Ok(Some(budget))
                )
                .is_err()
            );
        }
        assert!(k.admit_background(f, "bot", &l, 0, &events).is_err());
        assert!(
            matches!(k.claim_inbox_batch(f,"bot",&l,0,&events,&hash(b"fixture"),None,||Ok(Some(1)))?,BackgroundClaim::New{turn:next,..} if next!=turn)
        );
    }
    Ok(())
}

#[test]
fn external_model_dispatch_without_a_pending_write_does_not_pause_input() -> Result<()> {
    use peer_protocol::runtime_harness::RuntimeKind;
    for kind in [
        RuntimeKind::Acp,
        RuntimeKind::Codex,
        RuntimeKind::ClaudeCode,
    ] {
        for (launched, end, expected) in [
            (true, ExternalExit::Unconfirmed(None), "failed"),
            (true, ExternalExit::RejectedBeforeLaunch, "failed"),
            (true, ExternalExit::Stopped, "failed"),
            (false, ExternalExit::RejectedBeforeLaunch, "failed"),
            (false, ExternalExit::Stopped, "cancelled"),
        ] {
            let home = tempfile::tempdir()?;
            let mut k = MatterKernelV10::open_live(home.path())?;
            let l = k.initialize_workspace(F, 10000, "bot")?;
            let mut a = test_admission();
            a.binding.kind = kind;
            a.locked.kind = kind;
            let id = k.admit_foreground(ForegroundSubmission {
                workspace: "w",
                bot: "bot",
                logical: &l,
                generation: 0,
                input: "in",
                text: "hello",
                question: None,
                admission: Some(&a),
                now: F.now,
            })?;
            let claim = k.claim_next_due_input(op("claim"), &l, 1000)?.unwrap();
            k.transition_attempt(op("start"), &id, claim.version, Transition::Running("acp"))?;
            let c = ForegroundExecution {
                fence: F,
                bot: "bot",
                logical: &l,
                generation: 0,
                attempt: &id,
                turn: "acp",
                lease_generation: claim.lease_generation,
            };
            if launched {
                k.authorize_external_launch(c)?;
                assert!(k.authorize_external_launch(c).is_err());
                k.record_foreground_transport(c,&json!({"id":"dispatch","turnId":"acp","kind":"direct_tool_step","runtimeProtocol":{"phase":"dispatch","status":"dispatched"}}))?;
                k.record_foreground_execution(c,&json!({"id":"acp","turnId":"acp","kind":"agent_turn","rounds":[{"toolCalls":[]}],"meta":{"diagnostic":{"timeout":"private-timeout-detail"}}}),&[])?;
            }
            k.end_external_foreground(c, end)?;
            assert!(k.authorize_external_launch(c).is_err());
            assert_eq!(k.db.query_row("SELECT state FROM turn_attempts WHERE attempt_id=? AND retryable=? AND lease_owner IS NULL AND lease_until IS NULL",params![id,launched],|r|r.get::<_,String>(0))?,expected);
            assert_eq!(
                count(&k.db, "SELECT count(*) FROM foreground_user_stops"),
                0
            );
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM timeline_outbox WHERE purpose='failure'"
                ),
                i64::from(!launched && expected == "failed")
            );
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM timeline_outbox WHERE payload_json LIKE '%private-timeout-detail%'"
                ),
                0
            );
            // The historical driver flag above is not proof of non-dispatch.
            // A recorded turn must never start a second attempt, even if
            // a later transport callback labels it rejected before launch.
            let retry = k.retry_attempt(op("retry"), &id, claim.version + 2);
            if launched {
                assert!(matches!(retry, Err(Error::Fenced)), "{retry:?}");
            } else {
                assert!(matches!(retry, Err(Error::Conflict)), "{retry:?}");
            }
            assert_eq!(count(&k.db, "SELECT count(*) FROM turn_attempts"), 1);
            if expected == "failed" {
                let next = k.admit_foreground(ForegroundSubmission {
                    workspace: "w",
                    bot: "bot",
                    logical: &l,
                    generation: 0,
                    input: "after-login",
                    text: "next message",
                    question: None,
                    admission: Some(&a),
                    now: F.now,
                })?;
                assert_ne!(next, id);
                let claimed = k
                    .claim_next_due_input(op("claim-after-login"), &l, 1000)?
                    .expect("the independent next message must be claimable");
                assert_eq!(claimed.attempt_id, next);
                assert_eq!(claimed.input_id, "after-login");
            }
            if expected == "effect_unknown" {
                assert!(k.erase_workspace(F, false).is_err())
            }
        }
    }
    Ok(())
}

#[test]
fn private_result_pending_blocks_erase_and_committed_file_is_removed() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    let attempt = k.enqueue_input(op("submit"), &l, "input", "test")?;
    let a = k.claim_next_due_input(op("claim"), &l, 500)?.unwrap();
    k.transition_attempt(
        op("start"),
        &attempt,
        a.version,
        Transition::Running("turn"),
    )?;
    k.db.execute(
        "INSERT INTO foreground_execution_state VALUES(?,0,1,?,'turn',1,'running','{}')",
        params![l, attempt],
    )?;
    let id = uuid::Uuid::new_v4().to_string();
    let dir = Path::new(k.db.path().unwrap())
        .parent()
        .unwrap()
        .join(format!("private-result-{id}"));
    std::fs::create_dir(&dir)?;
    std::fs::write(dir.join("test"), b"private")?;
    k.db.execute(
        "INSERT INTO foreground_artifacts VALUES('w',?,0,?,'turn','call',?,?,'utf8',7,'pending')",
        params![l, attempt, id, hash(b"private")],
    )?;
    assert!(k.erase_workspace(F, true).is_err());
    assert!(dir.is_dir());
    k.db.execute(
        "UPDATE foreground_artifacts SET commit_state='committed'",
        [],
    )?;
    k.erase_workspace(F, true)?;
    assert!(!dir.exists());
    assert_eq!(count(&k.db, "SELECT count(*) FROM foreground_artifacts"), 0);
    Ok(())
}

#[test]
fn worker_question_gate_is_single_use_and_bound_to_the_waiting_attempt() -> Result<()> {
    for stopped in [false, true] {
        let (_dir, mut k, _) = fixture()?;
        k.post_question(op("question"), R, 1, &json!("choose"))?;
        let r = Run { version: 2, ..R };
        k.claim_due_mail(op("lease"), r, 200)?;
        let q = json!([{"questionId":"choice","prompt":"Which?","options":[{"id":"a","label":"alpha"}],"allowFreeText":false}]);
        for wrong in [Run { epoch: 1, ..r }, Run { run: "other", ..r }] {
            assert!(
                k.escalate_question(op("wrong"), wrong, LEASE, "bot", &q)
                    .is_err()
            );
            assert!(
                k.post_answer(op("wrong"), wrong, LEASE, &json!("x"))
                    .is_err()
            );
        }
        let gate = k.escalate_question(op("emit"), r, LEASE, "bot", &q)?;
        assert_eq!(k.escalate_question(op("emit"), r, LEASE, "bot", &q)?, gate);
        assert!(k.post_answer(op("late"), r, LEASE, &json!("x")).is_err());
        assert!(k.escalate_question(op("dup"), r, LEASE, "bot", &q).is_err());
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM worker_mailbox WHERE kind='answer'"
            ),
            0
        );
        assert!(
            k.answer_decision_gate(
                op("bad"),
                &gate,
                1,
                &json!([{"questionId":"choice","optionId":"fake"}])
            )
            .is_err()
        );
        k.answer_decision_gate(
            op("owner"),
            &gate,
            1,
            &json!([{"questionId":"choice","optionId":"a"}]),
        )?;
        let c = k.claim_gate(op("continue"), "bot", &gate, 200)?.unwrap();
        if stopped {
            k.db.execute(
                "UPDATE matter_runs SET state='stopping',version=version+1",
                [],
            )?;
        }
        k.finish_gate_turn(op("close"), &c, Some("untrusted"))?;
        assert!(
            k.finish_gate_turn(op("again"), &c, Some("untrusted"))
                .is_err()
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM worker_mailbox WHERE kind='answer'"
            ),
            i64::from(!stopped)
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM worker_mailbox WHERE kind='answer' AND reply_to_seq=1 AND payload_json->>'answer'='alpha'"
            ),
            i64::from(!stopped)
        );
    }
    Ok(())
}

#[test]
fn pending_brief_renewal_is_not_a_maintenance_proof() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut writer = MatterKernelV10::open_live(home)?;
    let l = writer.initialize_workspace(F, 10000, "bot")?;
    writer.db.execute("INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at)
 VALUES('m','w','bot',?1,1,1,'{}','pending','research_report',1,1)",[&l])?;
    let c = [("w", "bot")];
    // The compatibility writer persists explicit null/false for new briefs.
    writer.db.execute(
        "UPDATE matters SET cancel_json=json_object('reason',NULL,'settling',json('false'))",
        [],
    )?;
    let mut hb = WorkspaceHeartbeat::open(home)?;
    for now in [200, 400] {
        assert!(
            hb.renew_quiet_host_batch(home, &c, "host", now)?
                .contains("w")
        );
    }
    assert!(hb.needs_matter_maintenance("w", "bot")?);
    assert!(!hb.renew_idle(home, "w", "bot", "host", 500)?);
    writer.db.execute(
        "UPDATE matters SET cancel_json=json_set(cancel_json,'$.settling',json('true'))",
        [],
    )?;
    assert!(
        WorkspaceHeartbeat::open(home)?
            .renew_quiet_host_batch(home, &c, "host", 550)?
            .is_empty()
    );
    writer
        .db
        .execute("UPDATE matters SET cancel_json=NULL", [])?;
    writer.enqueue_admitted_input(op("a"), &l, "i", "hi", None, Some(&test_admission()))?;
    assert!(matches!(
        hb.renew_quiet_host_batch(home, &c, "host", 600),
        Err(Error::Fenced)
    ));
    assert!(
        WorkspaceHeartbeat::open(home)?
            .renew_quiet_host_batch(home, &c, "host", 700)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn idle_batch_only_renews_owned_quiet_workspaces() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut writer = MatterKernelV10::open_live(home)?;
    let l = writer.initialize_workspace(F, 10000, "bot")?;
    writer.initialize_workspace(
        Fence {
            workspace: "quiet",
            ..F
        },
        10000,
        "b",
    )?;
    writer.initialize_workspace(
        Fence {
            workspace: "foreign",
            owner: "other",
            ..F
        },
        10000,
        "c",
    )?;
    writer.enqueue_admitted_input(op("a"), &l, "i", "hi", None, Some(&test_admission()))?;
    let mut heartbeat = WorkspaceHeartbeat::open(home)?;
    let candidates = [("w", "bot"), ("quiet", "b"), ("foreign", "c")];
    for now in [200, 400] {
        assert_eq!(
            heartbeat.renew_idle_batch(home, &candidates, "host", now)?,
            std::collections::BTreeSet::from(["quiet".to_owned()])
        );
        assert_eq!(
            writer.workspace_writer_state("quiet")?.unwrap().lease_until,
            now + 15000
        );
        for w in ["w", "foreign"] {
            assert_eq!(
                writer.workspace_writer_state(w)?.unwrap().lease_until,
                10000
            );
        }
    }
    Ok(())
}

#[test]
fn idle_heartbeat_never_takes_over_or_hides_new_work() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut writer = MatterKernelV10::open_live(home)?;
    let l = writer.initialize_workspace(F, 10000, "bot")?;
    let mut heartbeat = WorkspaceHeartbeat::open(home)?;
    assert!(!heartbeat.renew_idle(home, "w", "bot", "other", 200)?);
    assert!(!heartbeat.renew_idle(home, "w", "bot", "host", 10000)?);
    assert!(heartbeat.renew_idle(home, "w", "bot", "host", 200)?);
    assert!(heartbeat.renew_idle(home, "w", "bot", "host", 400)?);
    assert!(!heartbeat.needs_matter_maintenance("w", "bot")?);
    let state = writer.workspace_writer_state("w")?.unwrap();
    assert_eq!((state.generation, state.lease_until), (1, 15400));
    writer.enqueue_admitted_input(op("a"), &l, "i", "hi", None, Some(&test_admission()))?;
    assert!(heartbeat.needs_matter_maintenance("w", "bot")?);
    assert!(matches!(
        heartbeat.renew_idle(home, "w", "bot", "host", 600),
        Err(Error::Fenced)
    ));
    assert!(!WorkspaceHeartbeat::open(home)?.renew_idle(home, "w", "bot", "host", 700)?);
    assert_eq!(writer.foreground_depth("w", "bot", &l)?.queued, 1);
    Ok(())
}

#[test]
fn heartbeat_maintenance_detail_rebuilds_cache_without_relaxing_lease_fence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut writer = MatterKernelV10::open_live(home)?;
    let l1 = writer.initialize_workspace(
        Fence {
            workspace: "w1",
            ..F
        },
        10000,
        "bot1",
    )?;
    let l2 = writer.initialize_workspace(
        Fence {
            workspace: "w2",
            ..F
        },
        10000,
        "bot2",
    )?;
    for (ws, bot, logical, mid, sid, rid) in [
        ("w1", "bot1", &l1, "m1", "s1", "r1"),
        ("w2", "bot2", &l2, "m2", "s2", "r2"),
    ] {
        writer.db.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json,cancel_json)
             VALUES(?1,?2,?3,?4,1,1,'{}','delivered','research_report',1,1,'{}','{}')",
            params![mid, ws, bot, logical],
        )?;
        writer.db.execute(
            "INSERT INTO matter_session_owners VALUES(?1,?2,?3)",
            params![ws, sid, mid],
        )?;
        writer.db.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state)
             VALUES(?1,?2,?3,1,?4,0,1,'read_only','worktree','research_report','{}','d','settled')",
            params![rid, ws, mid, sid],
        )?;
        writer.db.execute(
            "INSERT INTO run_resources VALUES(?1,1,'unknown',NULL,'{}')",
            params![rid],
        )?;
    }

    let mut heartbeat = WorkspaceHeartbeat::open(home)?;
    let candidates = [("w1", "bot1"), ("w2", "bot2")];
    assert_eq!(
        heartbeat.renew_idle_batch(home, &candidates, "host", 200)?,
        std::collections::BTreeSet::from(["w1".to_owned(), "w2".to_owned()])
    );

    // Initial query caches under detail_version == version; repeat hits cache with 0 queries.
    let d1 = heartbeat.maintenance_need_detail("w1", "bot1")?;
    assert!(!d1.has_business_work && d1.has_resource_work);
    assert_eq!(heartbeat.detail_query_count(), 1);
    assert_eq!(heartbeat.maintenance_need_detail("w1", "bot1")?, d1);
    assert_eq!(heartbeat.detail_query_count(), 1);

    // External MaintenanceWriter commit advances PRAGMA data_version without touching self.version.
    let mut maint = MaintenanceWriter::open_live(home)?;
    maint.update_run_resource("r1", 1, "cleaned", "self-heal:worktree-absent", &json!({}))?;

    // First post-commit read invalidates stale entries, rebuilds detail_version cache, and returns fresh detail.
    let d1_after = heartbeat.maintenance_need_detail("w1", "bot1")?;
    assert!(!d1_after.has_business_work && !d1_after.has_resource_work);
    assert_eq!(heartbeat.detail_query_count(), 2);
    // Subsequent reads for w1 hit the rebuilt detail_version cache (zero SQLite scans).
    assert_eq!(heartbeat.maintenance_need_detail("w1", "bot1")?, d1_after);
    assert_eq!(heartbeat.detail_query_count(), 2);

    // Sibling workspace w2 populates its own entry at the same detail_version without evicting w1.
    let d2 = heartbeat.maintenance_need_detail("w2", "bot2")?;
    assert!(!d2.has_business_work && d2.has_resource_work);
    assert_eq!(heartbeat.detail_query_count(), 3);
    assert_eq!(heartbeat.maintenance_need_detail("w1", "bot1")?, d1_after);
    assert_eq!(heartbeat.maintenance_need_detail("w2", "bot2")?, d2);
    assert_eq!(heartbeat.detail_query_count(), 3);

    // Another external business write invalidates detail_version and proves `proven` was never relaxed.
    writer.db.execute(
        "UPDATE matters SET status='pending' WHERE matter_id='m1'",
        [],
    )?;
    let d1_busy = heartbeat.maintenance_need_detail("w1", "bot1")?;
    assert!(d1_busy.has_business_work && !d1_busy.has_resource_work);
    assert_eq!(heartbeat.detail_query_count(), 4);
    assert_eq!(heartbeat.maintenance_need_detail("w1", "bot1")?, d1_busy);
    assert_eq!(heartbeat.detail_query_count(), 4);

    // ADR 163 fencing invariant: renew_idle_batch MUST still fail with Error::Fenced on original self.version!
    assert!(matches!(
        heartbeat.renew_idle_batch(home, &candidates, "host", 600),
        Err(Error::Fenced)
    ));
    Ok(())
}

#[test]
fn idle_terminal_history_excludes_each_pending_domain() -> Result<()> {
    let home = tempfile::tempdir()?;
    let home = home.path();
    let mut k = MatterKernelV10::open_live(home)?;
    let l = k.initialize_workspace(F, 10000, "bot")?;
    k.db.execute("INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json,cancel_json)
        VALUES('m','w','bot',?,1,1,'{}','delivered','research_report',1,1,'{}','{}')",[&l])?;
    let idle = || WorkspaceHeartbeat::open(home)?.renew_idle(home, "w", "bot", "host", 200);
    assert!(idle()?);
    k.db.execute_batch("UPDATE matters SET status='cancelled';
        INSERT INTO matter_session_owners VALUES('w','s','m');
        INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state)
        VALUES('r','w','m',1,'s',0,1,'read_only','none','research_report','{}','d','settled')")?;
    assert!(idle()?);
    assert!(!k.needs_matter_maintenance("w")?);
    k.db.execute_batch("INSERT INTO run_resources VALUES('r',1,'live',NULL,'{}')")?;
    let mut proof = WorkspaceHeartbeat::open(home)?;
    assert!(proof.renew_idle(home, "w", "bot", "host", 200)?);
    assert!(proof.needs_matter_maintenance("w", "bot")?);
    k.db.execute_batch("UPDATE run_resources SET worktree_cleanup_state='cleaned'")?;
    assert!(!proof.needs_matter_maintenance("w", "bot")?);
    for (pending, settle) in [
        (
            "UPDATE matters SET status='pending'",
            "UPDATE matters SET status='cancelled'",
        ),
        (
            "UPDATE matters SET cancel_json=json_object('settling',1)",
            "UPDATE matters SET cancel_json='{}'",
        ),
        (
            "UPDATE matter_runs SET state='running'",
            "UPDATE matter_runs SET state='settled'",
        ),
        (
            "INSERT INTO worker_mailbox(matter_id,run_id,epoch,seq,kind,idempotency_key,fingerprint,state,next_due_at,payload_json,created_at) VALUES('m','r',0,1,'notice','k','f','pending',1,'{}',1)",
            "UPDATE worker_mailbox SET state='acked',ack_at=1",
        ),
        (
            "INSERT INTO decision_gates VALUES('g','w','m',1,'','[{}]','open',NULL,NULL,'at','at',1)",
            "UPDATE decision_gates SET status='cancelled'",
        ),
        (
            "INSERT INTO gate_continuation(gate_id,gate_version,matter_id,run_id,state,next_due_at) VALUES('g',1,'m','r','pending',0)",
            "UPDATE gate_continuation SET state='committed'",
        ),
        (
            "INSERT INTO timeline_outbox(deterministic_message_id,entity_kind,entity_id,purpose,target_logical_conversation_id,seq,payload_json,payload_digest,state,next_due_at) SELECT 'id','legacy','e','history',logical_conversation_id,1,'{}','d','pending',1 FROM logical_conversations",
            "UPDATE timeline_outbox SET state='acked'",
        ),
    ] {
        k.db.execute_batch(pending)?;
        assert!(!idle()?, "{pending}");
        assert!(k.needs_matter_maintenance("w")?);
        k.db.execute_batch(settle)?;
        assert!(idle()?, "{settle}");
    }
    Ok(())
}

#[test]
fn live_cache_rechecks_schema_and_receipt() -> Result<()> {
    for sql in [
        "CREATE TABLE unexpected(a TEXT)",
        "UPDATE schema_migrations SET checksum='tampered' WHERE version=10",
    ] {
        let home = tempfile::tempdir()?;
        let k = MatterKernelV10::open_live(home.path())?;
        drop(MatterKernelV10::open_live(home.path())?);
        k.db.execute_batch(sql)?;
        assert!(matches!(
            MatterKernelV10::open_live(home.path()),
            Err(Error::Corrupt)
        ));
    }
    Ok(())
}

#[test]
fn segment_time_inheritance_requires_known_rows_and_local_anchor() -> Result<()> {
    use importer::*;
    use legacy_archive::*;
    for (line, ok) in [
        (
            "{\"id\":\"lifecycle-a\"}\n{\"id\":\"normal\",\"timestamp\":123}\n{\"id\":\"tool\",\"kind\":\"direct_tool_step\"}\n",
            true,
        ),
        ("{\"id\":\"lifecycle-a\"}\n", false),
        (
            "{\"id\":\"user\"}\n{\"id\":\"other\",\"timestamp\":1}\n",
            false,
        ),
        ("{\"id\":\"a\",\"timestamp\":123}\n{", false),
        ("{\"id\":\"a\",\"timestamp\":123}\n{invalid}\n", false),
        (
            "{\"id\":\"a\",\"timestamp\":123,\"conversationId\":\"other\"}\n",
            false,
        ),
    ] {
        let home = tempfile::tempdir()?;
        let path = home.path().join("root.jsonl");
        fs::write(&path, line)?;
        let scope = ArchiveScope {
            workspace_id: "w".into(),
            bot_id: "bot".into(),
        };
        let src = SnapshotSource {
            database: None,
            registrations: vec![Registration {
                scope: scope.clone(),
                legacy_scope: None,
                logical_conversation_id: id(),
                chain: vec!["root".into()],
                siblings: Default::default(),
                threads: Default::default(),
            }],
            files: vec![SourceFile {
                scope: scope.clone(),
                bound_to: Some(scope),
                path,
                kind: ArchiveRecordKind::Root,
                conversation: "root".into(),
                ordinal_base: 0,
                physical_id: "p".into(),
                generation: 1,
                legacy_key: "root".into(),
                summary: String::new(),
                parent: None,
                expected_digest: None,
            }],
        };
        let root = home.path().join("candidate");
        import_snapshot(
            &src,
            &root,
            &ImportOptions {
                max_segment_messages: 100,
                batch_budget: None,
                now_ms: 1,
            },
        )?;
        let k = MatterKernelV10::open_isolated(&root)?;
        assert_ne!(k.verify_shadow(&src)?[0].quarantined(), ok, "{line}");
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM legacy_map WHERE kind='message' AND proof_json->>'message_created_at_utc_ms'=123"
            ),
            if ok { 3 } else { 0 }
        );
    }
    Ok(())
}

#[test]
fn adr164_v10_schema_sql_zero_byte_change_guard() {
    use sha2::{Digest, Sha256};
    const EXPECTED_BYTES: usize = 39_384;
    const EXPECTED_SHA256: &str =
        "d912dcbac357cc65299373f199b20a5e0838ff04e9a87c1ed2c83a486d1c7025";
    #[cfg(windows)]
    let schema_owned = include_str!("schema.sql")
        .replace("\r\n", "\n")
        .into_bytes();
    #[cfg(windows)]
    let schema_sql: &[u8] = &schema_owned;
    #[cfg(not(windows))]
    let schema_sql: &[u8] = include_bytes!("schema.sql");
    assert_eq!(
        schema_sql.len(),
        EXPECTED_BYTES,
        "ADR 164 Wave A forbids modifying crates/peer-store/src/matter/v10/schema.sql by even 1 byte"
    );
    let actual = format!("{:x}", Sha256::digest(schema_sql));
    assert_eq!(
        actual, EXPECTED_SHA256,
        "v10/schema.sql SHA-256 drifted from locked rc-55-train baseline"
    );
}

#[test]
fn worker_question_gate_succeeds_across_writer_generation_restart() -> Result<()> {
    let (_dir, mut k) = parked_fixture()?;
    let r = Run { version: 2, ..R };
    k.claim_due_mail(op("lease"), r, 200)?;
    let q = json!([{"questionId":"perm","prompt":"Allow reading peer-knowledge?","options":[],"allowFreeText":true}]);
    let gate = k.escalate_question(op("emit"), r, LEASE, "bot", &q)?;

    // Simulate app upgrade/restart: writer generation advances from 1 -> 2.
    let gen2 = k.acquire_or_renew_workspace_lease("w", "host-2", Some(1), 20_000, 10_000)?;
    assert_eq!(gen2.generation, 2);
    let f2 = Fence {
        workspace: "w",
        owner: "host-2",
        generation: gen2.generation,
        now: 20_000,
    };
    let op2 = |key| Operation { key, fence: f2 };

    k.answer_decision_gate(
        op2("owner-answer"),
        &gate,
        1,
        &json!([{"questionId":"perm","text":"我现在给你放开权限了 你可以直接去读了"}]),
    )?;
    let claim = k.claim_gate(op2("claim"), "bot", &gate, 20_500)?.unwrap();
    assert!(claim.worker_question);
    k.finish_gate_turn(op2("finish"), &claim, Some("owner_decision"))?;

    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM gate_continuation WHERE state='committed'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE kind='answer' AND state='pending' AND reply_to_seq=1 AND payload_json->>'answer'='我现在给你放开权限了 你可以直接去读了'"
        ),
        1
    );
    Ok(())
}

#[test]
fn parked_cancelled_allows_escalated_question_gate_and_clears_unknown_continuation() -> Result<()> {
    let (_dir, mut k) = parked_fixture()?;
    let r = Run { version: 2, ..R };
    k.claim_due_mail(op("lease"), r, 200)?;
    let q = json!([{"questionId":"perm","prompt":"Allow?","options":[],"allowFreeText":true}]);
    let gate = k.escalate_question(op("emit"), r, LEASE, "bot", &q)?;
    k.answer_decision_gate(
        op("answer"),
        &gate,
        1,
        &json!([{"questionId":"perm","text":"yes"}]),
    )?;
    // Poison gate_continuation into 'unknown' (legacy #61 state) with no worker answer written.
    k.db.execute(
        "UPDATE gate_continuation SET state='unknown' WHERE gate_id=?",
        [&gate],
    )?;

    let digest = hash(b"confirmed stop for escalated parked worker");
    let proof = HostTermination {
        session: "s",
        attempt: 1,
        failure_code: None,
        checkout_failure: None,
        receipt_digest: &digest,
        kind: TerminationKind::ParkedCancelled {
            released_token: 1,
            question_seq: 1,
            checkpoint_version: 2,
        },
    };
    k.record_termination(op("proof"), r, proof)?;
    k.terminate_without_report(op("cancel"), r, "proof", proof)?;
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM gate_continuation WHERE state='unknown'"
        ),
        0
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_runs WHERE run_id='r' AND state='settled'"
        ),
        1
    );
    Ok(())
}

#[test]
fn gate_answer_resets_retry_budget_and_settled_creator_avoids_unknown() -> Result<()> {
    let (_dir, mut k, _) = fixture()?;
    let mut gate = String::new();
    for rev in 1..=4 {
        gate = k.evaluate_and_record_autonomous_retry(
            op(&format!("retry-{rev}")),
            R,
            rev,
            Retry::HandoffRun,
            false,
            false,
        )?;
    }
    assert_eq!(count(&k.db, "SELECT retry_idle FROM matters"), 3);
    assert_eq!(count(&k.db, "SELECT retry_total FROM matters"), 3);

    k.answer_decision_gate(op("owner-unblock"), &gate, 1, &json!([{"continue":true}]))?;
    assert_eq!(count(&k.db, "SELECT retry_idle FROM matters"), 0);
    assert_eq!(count(&k.db, "SELECT retry_total FROM matters"), 0);
    assert_eq!(
        k.evaluate_and_record_autonomous_retry(
            op("retry-after-reset"),
            R,
            5,
            Retry::HandoffRun,
            false,
            false,
        )?,
        "allowed"
    );

    // Settled current authorized run: answering gate must NOT poison gate_continuation='unknown'.
    let (_dir2, mut k2, _) = fixture()?;
    k2.db.execute(
        "UPDATE matter_runs SET state='settled',ended_at=101,version=version+1 WHERE run_id='r'",
        [],
    )?;
    k2.db.execute(
        "UPDATE matters SET status='waiting',waiting_json='{\"kind\":\"decision\"}',revision=1 WHERE matter_id='m'",
        [],
    )?;
    k2.db.execute(
        "INSERT INTO decision_gates VALUES('g-settled','w','m',1,'','[{}]','open',NULL,'r','t','t',1)",
        [],
    )?;
    k2.answer_decision_gate(
        op("answer-settled"),
        "g-settled",
        1,
        &json!([{"text":"continue"}]),
    )?;
    assert_eq!(
        count(
            &k2.db,
            "SELECT count(*) FROM gate_continuation WHERE state='unknown'"
        ),
        0
    );
    assert_eq!(
        count(
            &k2.db,
            "SELECT count(*) FROM timeline_outbox WHERE entity_kind='gate' AND purpose='answered/v2'"
        ),
        1
    );
    let wake = k2
        .read_answered_gate_wake_target("w", "g-settled")?
        .expect("settled creator gate should yield Main Bot wake target");
    assert_eq!(wake.matter_id, "m");
    Ok(())
}

#[test]
fn startup_self_heal_heals_stranded_gate_once_and_preserves_effect_unknown_and_idle() -> Result<()>
{
    // 1. Stranded #61-shaped parked worker with poisoned gate_continuation='unknown'.
    let (_dir, mut k) = parked_fixture()?;
    let r = Run { version: 2, ..R };
    k.claim_due_mail(op("lease"), r, 200)?;
    let q = json!([{"questionId":"perm","prompt":"Allow?","options":[],"allowFreeText":true}]);
    let gate = k.escalate_question(op("emit"), r, LEASE, "bot", &q)?;
    k.answer_decision_gate(
        op("owner"),
        &gate,
        1,
        &json!([{"questionId":"perm","text":"allow now"}]),
    )?;
    k.db.execute(
        "UPDATE gate_continuation SET state='unknown' WHERE gate_id=?",
        [&gate],
    )?;

    let gen2 = k.acquire_or_renew_workspace_lease("w", "host-2", Some(1), 20_000, 10_000)?;
    let f2 = Fence {
        workspace: "w",
        owner: "host-2",
        generation: gen2.generation,
        now: 20_000,
    };
    let first = k.heal_stranded_answered_gates(f2)?;
    assert_eq!(first.worker_gates.len(), 1);
    assert_eq!(first.worker_gates[0].gate_id, gate);
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM gate_continuation WHERE state='pending'"
        ),
        1
    );
    // Second heal pass must be strictly idempotent (zero duplicate heals).
    let second = k.heal_stranded_answered_gates(f2)?;
    assert!(second.worker_gates.is_empty());
    assert!(second.main_bot_gates.is_empty());

    // 2. Negative T6: effect_unknown run MUST NEVER be auto-healed.
    let (_dir2, mut k2) = parked_fixture()?;
    k2.claim_due_mail(op("lease"), r, 200)?;
    let g2 = k2.escalate_question(op("emit"), r, LEASE, "bot", &q)?;
    k2.answer_decision_gate(
        op("owner"),
        &g2,
        1,
        &json!([{"questionId":"perm","text":"allow now"}]),
    )?;
    k2.db.execute(
        "UPDATE gate_continuation SET state='unknown' WHERE gate_id=?",
        [&g2],
    )?;
    k2.db.execute(
        "UPDATE matter_runs SET state='effect_unknown',version=version+1 WHERE run_id='r'",
        [],
    )?;
    let blocked = k2.heal_stranded_answered_gates(F)?;
    assert!(blocked.worker_gates.is_empty());
    assert!(blocked.main_bot_gates.is_empty());
    assert_eq!(
        count(
            &k2.db,
            "SELECT count(*) FROM gate_continuation WHERE state='unknown'"
        ),
        1
    );

    // 3. Gate 6 idle check: after a workspace has no open work, renew_idle succeeds with 0 scans.
    let dir3 = tempfile::tempdir()?;
    let mut k3 = MatterKernelV10::open_live(dir3.path())?;
    let _l3 = k3.initialize_workspace(F, 10_000, "bot")?;
    let healed_empty = k3.heal_stranded_answered_gates(F)?;
    assert!(healed_empty.worker_gates.is_empty());
    assert!(healed_empty.main_bot_gates.is_empty());
    let mut hb = WorkspaceHeartbeat::open(dir3.path())?;
    assert!(hb.renew_idle(dir3.path(), "w", "bot", "host", 200)?);
    assert!(!hb.needs_matter_maintenance("w", "bot")?);
    Ok(())
}

#[test]
fn fail_gate_turn_retries_bounded_before_unknown() -> Result<()> {
    let (_dir, mut k, _) = fixture()?;
    k.db.execute(
        "INSERT INTO decision_gates VALUES('g','w','m',1,'','[{}]','open',NULL,'r','t','t',1)",
        [],
    )?;
    k.answer_decision_gate(op("ans"), "g", 1, &json!([{"continue":true}]))?;

    // Attempt 1 fails definitely -> retries with backoff.
    let c1 = k.claim_gate(op("c1"), "bot", "g", 500)?.unwrap();
    assert_eq!(c1.generation, 1);
    assert_eq!(k.fail_gate_turn(op("f1"), &c1, false)?, "retrying");
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM gate_continuation WHERE state='pending'"
        ),
        1
    );

    // Attempt 2 fails definitely -> retries with backoff.
    let f2 = Fence { now: 3000, ..F };
    let c2 = k
        .claim_gate(
            Operation {
                key: "c2",
                fence: f2,
            },
            "bot",
            "g",
            4000,
        )?
        .unwrap();
    assert_eq!(c2.generation, 2);
    assert_eq!(
        k.fail_gate_turn(
            Operation {
                key: "f2",
                fence: f2
            },
            &c2,
            false
        )?,
        "retrying"
    );

    // Attempt 3 fails -> transitions to 'unknown'.
    let f3 = Fence { now: 8000, ..F };
    let c3 = k
        .claim_gate(
            Operation {
                key: "c3",
                fence: f3,
            },
            "bot",
            "g",
            9000,
        )?
        .unwrap();
    assert_eq!(c3.generation, 3);
    assert_eq!(
        k.fail_gate_turn(
            Operation {
                key: "f3",
                fence: f3
            },
            &c3,
            false
        )?,
        "pending_reconciliation"
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM gate_continuation WHERE state='unknown'"
        ),
        1
    );
    Ok(())
}

#[test]
fn autonomous_wake_handoff_idempotency_quiet_settle_link_and_zero_pending_leak() -> Result<()> {
    exercise_report_handoff(false)
}

#[test]
fn delivered_report_relinks_only_after_confirmed_indexed_answer_and_survives_restart() -> Result<()>
{
    exercise_report_handoff(true)
}

fn exercise_report_handoff(legacy_cancel: bool) -> Result<()> {
    let (dir, mut k, l) = fixture()?;
    let admission = test_admission();
    let res = k.settle_run(op("settle-1"), R, evidence("rep-1"))?;
    let r_settled = Run { version: 2, ..R };

    // 1. Without real main-chat history, autonomous_wake must NOT activate (preserves isolated tests).
    let elig_empty = k.autonomous_wake_eligibility("w", "bot", &l, "m", &res)?;
    assert!(!elig_empty.has_real_history);
    assert!(!elig_empty.eligible());

    let due = DueScheduleFilter {
        sources: Some(vec![DueKind::Mail]),
        task_turns_only: true,
        ..Default::default()
    };
    let key = json!(["r", 0, 1]).to_string();
    assert_eq!(
        k.peek_next_due_work(F.now, &due)?
            .ready_items
            .pop()
            .unwrap()
            .key,
        key
    );

    // 2. Admit one real owner input -> becomes eligible.
    k.enqueue_admitted_input(
        op("owner-1"),
        &l,
        "owner-msg-1",
        "Handle all steps",
        None,
        Some(&admission),
    )?;
    let elig = k.autonomous_wake_eligibility("w", "bot", &l, "m", &res)?;
    assert!(elig.eligible());

    // A stale peek cannot move a parent ahead of a committed user input.
    assert!(k.peek_next_due_work(F.now, &due)?.ready_items.is_empty());
    assert!(matches!(
        k.claim_task_turn(op("stale-claim"), "bot", &key, 5000),
        Err(Error::Conflict)
    ));
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE kind='settled' AND state='pending' AND attempts=0 AND ack_at IS NULL"
        ),
        1
    );
    // The original owner remains visible until claimed.
    let snap_win = k.interaction_snapshot("w", "bot", &l, None)?;
    let (pending, total, _) = snap_win.pending_inputs()?;
    assert_eq!(
        total, 1,
        "only owner-msg-1 should be visible in pending_inputs"
    );
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["inputId"], "owner-msg-1");
    drop(snap_win);

    // Complete the first owner through the real reply path. No silent finish.
    let owner_claim = k
        .claim_next_due_input(op("claim-owner"), &l, 5000)?
        .unwrap();
    assert_eq!(owner_claim.input_id, "owner-msg-1");
    k.transition_attempt(
        op("run-owner"),
        &owner_claim.attempt_id,
        owner_claim.version,
        Transition::Running("t-owner"),
    )?;
    let owner_exec = ForegroundExecution {
        fence: F,
        bot: "bot",
        logical: &l,
        generation: 0,
        attempt: &owner_claim.attempt_id,
        turn: "t-owner",
        lease_generation: owner_claim.lease_generation,
    };
    k.record_foreground_execution(
        owner_exec,
        &json!({"id":"t-owner","turnId":"t-owner","kind":"agent_turn"}),
        &[],
    )?;
    assert!(
        matches!(
            k.finish_quiet_autonomous_turn(owner_exec),
            Err(Error::Fenced)
        ),
        "ordinary user input must NEVER be silently finished via finish_quiet_autonomous_turn"
    );
    let owner_msg = k.seal_foreground_reply(
        owner_exec,
        &json!({"kind":"agent_reply","role":"assistant","content":"On it."}),
    )?;
    k.finish_foreground_reply(
        owner_exec,
        &json!({"id":"t-owner-final","turnId":"t-owner","kind":"agent_turn"}),
        &[],
    )?;
    assert!(!owner_msg.is_empty());

    // Claim the original settled mail once and keep its lease through handoff.
    assert_eq!(
        k.peek_next_due_work(F.now, &due)?
            .ready_items
            .pop()
            .unwrap()
            .key,
        key
    );
    let snap = k.claim_task_turn(op("claim-1"), "bot", &key, 5000)?;
    let mail = snap.target.unwrap();
    let result = snap.result.unwrap();
    let lease = Lease {
        seq: mail.seq,
        owner: "host",
        generation: mail.lease_generation,
        version: mail.version,
    };

    let replay = k
        .claim_task_turn(op("claim-1"), "bot", &key, 5000)?
        .target
        .unwrap();
    assert_eq!(
        (replay.seq, replay.lease_generation, replay.version),
        (lease.seq, lease.generation, lease.version)
    );
    assert!(matches!(
        k.claim_task_turn(op("duplicate-claim"), "bot", &key, 5000),
        Err(Error::Conflict)
    ));
    // Conversely, a later user input cannot steal a legally reserved lane,
    // even during the gap before the internal wake has been enqueued.
    k.enqueue_admitted_input(
        op("owner-late"),
        &l,
        "owner-msg-late",
        "Next task",
        None,
        Some(&admission),
    )?;
    assert!(
        k.claim_next_due_input(op("late-preemption"), &l, 5000)?
            .is_none()
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE kind='settled' AND state='leased' AND attempts=1 AND lease_generation=1 AND ack_at IS NULL"
        ),
        1
    );

    // 3. Atomic handoff + exact idempotency replay produces 1 attempt and 0 duplicate bubbles.
    let handoff = || AutonomousWakeHandoff {
        bot: "bot",
        logical: &l,
        run: r_settled,
        lease,
        result_id: &result.result_id,
        result_version: result.version,
        input_id: "auto-wake:r1",
        prompt_text: "[Autonomous Progression Wake]\nProceed to step 2.",
        evidence_digest: &result.evidence_digest,
        source_progress: true,
        progress_reason: "ok",
        counts_as_idle: true,
        worktree_fingerprint: None,
        verification_status: "passed",
        admission: &admission,
    };
    let attempt_1 = k.handoff_settled_to_autonomous_wake(op("handoff-1"), handoff())?;
    let attempt_1_replay = k.handoff_settled_to_autonomous_wake(op("handoff-1"), handoff())?;
    assert_eq!(attempt_1, attempt_1_replay);
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM turn_attempts WHERE input_id='auto-wake:r1'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE kind='settled' AND state='leased'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_results WHERE finalization_status='running' AND timeline_delivery_status='none'"
        ),
        1
    );

    // 4. pending_inputs() MUST hide autonomous_wake (and decision_gate) while exposing real owner input!
    let snap_win = k.interaction_snapshot("w", "bot", &l, None)?;
    let (pending, total, _) = snap_win.pending_inputs()?;
    assert_eq!(
        total, 1,
        "only owner-msg-late should be visible in pending_inputs"
    );
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["inputId"], "owner-msg-late");
    drop(snap_win);

    // 5. foreground_submission works cleanly for autonomous_wake (task = None).
    let sub = k
        .foreground_submission("w", "bot", &l, "auto-wake:r1")?
        .expect("autonomous_wake foreground submission");
    assert_eq!(sub["surface"], "autonomous_wake");
    assert_eq!(sub["workspaceId"], "w");
    assert!(sub["lockedRuntime"].is_object());

    // 7. Claim auto-wake:r1, record private agent_turn, and finish quietly -> state='answered' with NULL timeline_message_id!
    let wake_claim = k.claim_next_due_input(op("claim-wake"), &l, 5000)?.unwrap();
    assert_eq!(wake_claim.input_id, "auto-wake:r1");
    let claimed_info = k.claimed_input(F, "bot", &l, &wake_claim)?.unwrap();
    assert_eq!(claimed_info.surface, "autonomous_wake");
    assert_eq!(claimed_info.source_matter_id.as_deref(), Some("m"));
    assert_eq!(
        claimed_info.source_result_id.as_deref(),
        Some(result.result_id.as_str())
    );
    k.transition_attempt(
        op("run-wake"),
        &wake_claim.attempt_id,
        wake_claim.version,
        Transition::Running("t-wake-1"),
    )?;
    let wake_exec = ForegroundExecution {
        fence: F,
        bot: "bot",
        logical: &l,
        generation: 0,
        attempt: &wake_claim.attempt_id,
        turn: "t-wake-1",
        lease_generation: wake_claim.lease_generation,
    };
    // Missing private agent_turn must be fenced.
    assert!(matches!(
        k.finish_quiet_autonomous_turn(wake_exec),
        Err(Error::Fenced)
    ));
    k.record_foreground_execution(
        wake_exec,
        &json!({"id":"t-wake-1","turnId":"t-wake-1","kind":"agent_turn"}),
        &[],
    )?;
    k.db.execute(
        "UPDATE worker_mailbox SET lease_generation=lease_generation+1 WHERE run_id='r'",
        [],
    )?;
    assert!(matches!(
        k.finish_quiet_autonomous_turn(wake_exec),
        Err(Error::Fenced)
    ));
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE state='acked'"
        ),
        0
    );
    k.db.execute(
        "UPDATE worker_mailbox SET lease_generation=lease_generation-1 WHERE run_id='r'",
        [],
    )?;
    k.finish_quiet_autonomous_turn(wake_exec)?;
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE state='acked'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_results WHERE finalization_status='no_reply'"
        ),
        1
    );
    let (wake_state, wake_msg): (String, Option<String>) = k.db.query_row(
        "SELECT state, timeline_message_id FROM turn_attempts WHERE attempt_id=?",
        [&wake_claim.attempt_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(wake_state, "answered");
    assert!(wake_msg.is_none());

    close_breaker_fixture_turns(&mut k, &l, "owner-msg-late", F.now)?;
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM turn_attempts WHERE input_id='owner-msg-late' AND state='answered'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE state='acked' AND attempts=1 AND lease_generation=1"
        ),
        1
    );

    // 8. Second matter settles -> visible final reply -> terminal transaction links without duplicate timeline row!
    let r2 = Run {
        matter: "m2",
        run: "r2",
        epoch: 0,
        version: 1,
    };
    k.initialize_run(
        op("create-2"),
        &l,
        r2,
        "s2",
        &json!({"deliveryContract":"research_report","executionMode":"read_only","isolation":"none"}),
        10000,
    )?;
    let res2 = k.settle_run(op("settle-2"), r2, evidence("rep-2"))?;
    k.record_verification(
        op("verify-2"),
        Run { version: 2, ..r2 },
        &res2,
        1,
        "passed",
        &json!({"proof":"ref"}),
    )?;
    let snap2 = k.claim_task_turn(op("claim-2"), "bot", &json!(["r2", 0, 1]).to_string(), 5000)?;
    let mail2 = snap2.target.unwrap();
    let result2 = snap2.result.unwrap();
    k.handoff_settled_to_autonomous_wake(
        op("handoff-2"),
        AutonomousWakeHandoff {
            bot: "bot",
            logical: &l,
            run: Run { version: 2, ..r2 },
            lease: Lease {
                seq: mail2.seq,
                owner: "host",
                generation: mail2.lease_generation,
                version: mail2.version,
            },
            result_id: &result2.result_id,
            result_version: result2.version,
            input_id: "auto-wake:r2",
            prompt_text: "[Autonomous Progression Wake]\nWrap up.",
            evidence_digest: &result2.evidence_digest,
            source_progress: true,
            progress_reason: "ok",
            counts_as_idle: true,
            worktree_fingerprint: None,
            verification_status: "passed",
            admission: &admission,
        },
    )?;
    let wake2_claim = k
        .claim_next_due_input(op("claim-wake-2"), &l, 5000)?
        .unwrap();
    k.transition_attempt(
        op("run-wake-2"),
        &wake2_claim.attempt_id,
        wake2_claim.version,
        Transition::Running("t-wake-2"),
    )?;
    let wake2_exec = ForegroundExecution {
        fence: F,
        bot: "bot",
        logical: &l,
        generation: 0,
        attempt: &wake2_claim.attempt_id,
        turn: "t-wake-2",
        lease_generation: wake2_claim.lease_generation,
    };
    // #93: the parent resolves the matter *during* its own reporting turn.
    // A real cancellation must still fence that turn, unlike successful delivery.
    k.db.execute_batch("SAVEPOINT cancel_instead")?;
    host_write(&k.db).cancel_pending_notices("m2").unwrap();
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE run_id='r2' AND state='cancelled'"
        ),
        1
    );
    k.db.execute_batch("ROLLBACK TO cancel_instead; RELEASE cancel_instead")?;
    host_write(&k.db).retire_delivery_notices("m2").unwrap();
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE run_id='r2' AND state='leased' AND ack_at IS NULL"
        ),
        1,
        "delivery must preserve the active parent wake until its terminal reply"
    );
    k.db.execute("UPDATE matters SET status='delivered',delivery_json=json_object('summary','verified'),active_run_id='r2' WHERE matter_id='m2'", [])?;
    if legacy_cancel {
        host_write(&k.db).cancel_pending_notices("m2").unwrap();
    }
    let final_msg_id = k.seal_foreground_reply(
        wake2_exec,
        &json!({"kind":"agent_reply","role":"assistant","content":"All steps complete."}),
    )?;
    if legacy_cancel {
        // Previous builds lost the parent's finalization right after sealing.
        let attempt = &wake2_claim.attempt_id;
        let terminal = json!({"id":"t-wake-2","turnId":"t-wake-2","kind":"agent_turn"});
        assert!(matches!(
            k.finish_foreground_reply(wake2_exec, &terminal, &[]),
            Err(Error::Fenced)
        ));
        k.transition_attempt(
            op("interrupted-wake"),
            attempt,
            wake2_claim.version + 2,
            Transition::EffectUnknown,
        )?;
        while k.commit_next_timeline_item(F, &l)?.is_some() {}
        assert!(k.restore_confirmed_reports(F, "bot", &l)?.is_empty());
        let snap = k.read_bot_projection_snapshot("w", "bot", &l, None, 32)?;
        let row = snap
            .attempts
            .iter()
            .find(|a| &a.attempt_id == attempt)
            .unwrap();
        assert_eq!(
            k.indexed_answer("w", "bot", &l, row)?,
            Some(final_msg_id.clone())
        );
        k.verify_all_segments(F, &l)?;
        k.reconcile_effect_unknown(
            op("verify-legacy"),
            attempt,
            row.version,
            Transition::Answered,
            Reconciliation {
                operation_ref: &row.idempotency_key,
                evidence_ref: &final_msg_id,
                effect_confirmed: true,
            },
        )?;
        let completed = "SELECT count(*) FROM matter_results WHERE run_id='r2' AND finalization_status='completed' AND timeline_delivery_status='acked' AND finalization_reply_message_id=timeline_message_id";
        assert_eq!(count(&k.db, completed), 1);

        // The first, quiet settlement is unrelated. Close its fixture so
        // it cannot hide a missing startup signal for the delivered report.
        k.db.execute("UPDATE matters SET status='delivered',delivery_json=json_object('summary','quiet'),active_run_id='r' WHERE matter_id='m'", [])?;
        assert!(!k.scopes_with_active_obligations()?.contains("w"));
        // Old explicit recovery linked only the main chat. Recreate the exact
        // pre-upgrade result shape, reopen, and prove idempotent backfill.
        k.db.execute("UPDATE matter_results SET finalization_status='running',finalization_reply_message_id=NULL,finalization_summary=NULL,timeline_delivery_status='none',timeline_message_id=NULL,version=version-1 WHERE run_id='r2'",[])?;
        drop(k);
        let mut k = MatterKernelV10::open_isolated(dir.path())?;
        assert!(k.restore_confirmed_reports(F, "other-bot", &l)?.is_empty());
        k.db.execute(
            "UPDATE worker_mailbox SET lease_generation=lease_generation+1 WHERE run_id='r2'",
            [],
        )?;
        assert!(k.restore_confirmed_reports(F, "bot", &l)?.is_empty());
        k.db.execute(
            "UPDATE worker_mailbox SET lease_generation=lease_generation-1 WHERE run_id='r2'",
            [],
        )?;
        let before = k.read_bot_projection_snapshot("w", "bot", &l, None, 32)?;
        assert!(
            before
                .results
                .iter()
                .any(|r| r.run_id == "r2" && r.finalization_status == "running")
        );
        // A delivered matter may be the only remaining startup work for
        // a non-global bot. The scan must reach recovery without a new input.
        assert!(k.scopes_with_active_obligations()?.contains("w"));
        assert_eq!(k.restore_confirmed_reports(F, "bot", &l)?.len(), 1);
        assert!(k.restore_confirmed_reports(F, "bot", &l)?.is_empty());
        assert_eq!(count(&k.db, completed), 1);
        assert!(!k.scopes_with_active_obligations()?.contains("w"));
        let after = k.read_bot_projection_snapshot("w", "bot", &l, None, 32)?;
        assert_eq!(before.active_matter_count, after.active_matter_count + 1);
        assert!(after.results.iter().any(|r| r.run_id == "r2"
            && r.finalization_status == "completed"
            && r.timeline_delivery_status == "acked"));
        assert!(
            after
                .matters
                .iter()
                .any(|m| m.matter_id == "m2" && m.status == "delivered")
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM worker_mailbox WHERE run_id='r2' AND state='cancelled' AND ack_at IS NULL"
            ),
            1
        );
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM timeline_outbox WHERE purpose='answer' AND payload_json->>'text'='All steps complete.'"
            ),
            1
        );
        assert!(
            k.claim_next_due_input(op("never-repeat"), &l, 5000)?
                .is_none()
        );
        k.enqueue_admitted_input(
            op("after-proof"),
            &l,
            "next-input",
            "next",
            None,
            Some(&admission),
        )?;
        assert!(k.claim_next_due_input(op("has-next"), &l, 5000)?.is_some());
        return Ok(());
    }
    k.finish_foreground_reply(
        wake2_exec,
        &json!({"id":"t-wake-2","turnId":"t-wake-2","kind":"agent_turn"}),
        &[],
    )?;
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE state='acked' AND run_id='r2'"
        ),
        1
    );
    assert!(
        k.finish_foreground_reply(
            wake2_exec,
            &json!({"id":"t-wake-2","turnId":"t-wake-2","kind":"agent_turn"}),
            &[]
        )
        .is_err()
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM timeline_outbox WHERE entity_kind='result' AND purpose='reply'"
        ),
        0,
        "terminal transaction must NOT enqueue a second result/reply row"
    );
    while k.commit_next_timeline_item(F, &l)?.is_some() {}
    let (fin_status, fin_msg, fin_summary, tl_status, tl_msg): (
        String,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
    ) = k.db.query_row(
        "SELECT finalization_status,finalization_reply_message_id,finalization_summary,timeline_delivery_status,timeline_message_id
         FROM matter_results WHERE result_id=?",
        [&res2],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    assert_eq!(fin_status, "completed");
    assert_eq!(fin_msg.as_deref(), Some(final_msg_id.as_str()));
    assert_eq!(fin_summary.as_deref(), Some("All steps complete."));
    assert_eq!(tl_status, "acked");
    assert_eq!(tl_msg.as_deref(), Some(final_msg_id.as_str()));
    Ok(())
}

#[test]
fn leased_parent_expiry_never_acks_or_blocks_an_independent_target() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    let other = k.register_bot("w", "88f88243-2d5f-4a4a-9c88-64a98432d359")?;
    k.settle_run(op("settle"), R, evidence("report"))?;
    let key = json!(["r", 0, 1]).to_string();
    let mail = k
        .claim_task_turn(op("reserve"), "bot", &key, 500)?
        .target
        .unwrap();
    k.enqueue_input(op("later"), &l, "later", "later")?;
    k.enqueue_input(op("independent"), &other, "independent", "other")?;
    assert!(
        k.claim_next_due_input(op("no-preempt"), &l, 5000)?
            .is_none()
    );
    let independent = k
        .claim_next_due_input(op("take-other"), &other, 5000)?
        .unwrap();
    assert_eq!(independent.input_id, "independent");
    let expired = k.peek_next_due_work(
        500,
        &DueScheduleFilter {
            sources: Some(vec![DueKind::MailExpiry]),
            ..Default::default()
        },
    )?;
    assert_eq!(expired.ready_items.len(), 1);
    assert!(
        k.claim_next_due_input(
            Operation {
                key: "after-expiry",
                fence: Fence { now: 500, ..F }
            },
            &l,
            5000
        )?
        .is_none()
    );
    let current = k
        .read_task_turn_context("w", "m", "r", 0, Some(mail.seq), 0)?
        .target
        .unwrap();
    assert_eq!(
        (current.lease_generation, current.version),
        (mail.lease_generation, mail.version)
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE state='leased' AND ack_at IS NULL"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_results WHERE finalization_status='running'"
        ),
        1
    );
    Ok(())
}

// A breaker hop needs a settled predecessor. Exercise actual parent
// settlement instead of consuming a second mailbox while the first is leased.
fn close_breaker_fixture_turns(
    k: &mut MatterKernelV10,
    l: &str,
    target: &str,
    now: i64,
) -> Result<()> {
    let fence = Fence { now, ..F };
    for index in 0..4 {
        let key = format!("fixture-{target}-{index}");
        let claim = k
            .claim_next_due_input(Operation { fence, key: &key }, l, 5000)?
            .expect("pending breaker fixture input");
        let turn = format!("fixture-turn-{target}-{index}");
        k.transition_attempt(
            Operation { fence, key: &turn },
            &claim.attempt_id,
            claim.version,
            Transition::Running(&turn),
        )?;
        let c = ForegroundExecution {
            fence,
            bot: "bot",
            logical: l,
            generation: 0,
            attempt: &claim.attempt_id,
            turn: &turn,
            lease_generation: claim.lease_generation,
        };
        k.record_foreground_execution(
            c,
            &json!({"id":turn,"turnId":turn,"kind":"agent_turn"}),
            &[],
        )?;
        if claim.input_id == target && target.starts_with("auto-wake:") {
            k.finish_quiet_autonomous_turn(c)?;
            return Ok(());
        }
        assert!(!claim.input_id.starts_with("auto-wake:"));
        k.seal_foreground_reply(
            c,
            &json!({"kind":"agent_reply","role":"assistant","content":"Received."}),
        )?;
        k.finish_foreground_reply(
            c,
            &json!({"id":format!("{turn}-final"),"turnId":turn,"kind":"agent_turn"}),
            &[],
        )?;
        if claim.input_id == target {
            return Ok(());
        }
    }
    panic!("missing fixture input {target}");
}

#[test]
fn autonomous_chain_dual_breaker_thresholds_and_owner_watermark_resets() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    let admission = test_admission();
    k.enqueue_admitted_input(
        op("owner-init"),
        &l,
        "owner-0",
        "Start chain",
        None,
        Some(&admission),
    )?;
    close_breaker_fixture_turns(&mut k, &l, "owner-0", 100)?;

    // Helper to create + settle + claim a matter with given outcome & verification_json.
    let spawn_and_claim = |k: &mut MatterKernelV10,
                           tag: &str,
                           now: i64,
                           outcome: &str,
                           verification_json: Value|
     -> Result<(Run<'static>, Lease<'static>, ResultRecord)> {
        let m: &'static str = Box::leak(format!("m-{tag}").into_boxed_str());
        let r_id: &'static str = Box::leak(format!("r-{tag}").into_boxed_str());
        let s_id = format!("s-{tag}");
        let f = Fence { now, ..F };
        let run = Run {
            matter: m,
            run: r_id,
            epoch: 0,
            version: 1,
        };
        k.initialize_run(
            Operation { key: &format!("init-{tag}"), fence: f },
            &l,
            run,
            &s_id,
            &json!({"deliveryContract":"research_report","executionMode":"read_only","isolation":"none"}),
            50_000,
        )?;
        let res_id = k.settle_run(
            Operation {
                key: &format!("settle-{tag}"),
                fence: f,
            },
            run,
            Evidence {
                report_digest: &format!("dig-{tag}"),
                commit: None,
                evidence_refs: vec!["proof".into()],
                outcome,
                lease_token: 1,
            },
        )?;
        k.record_verification(
            Operation {
                key: &format!("ver-{tag}"),
                fence: f,
            },
            Run { version: 2, ..run },
            &res_id,
            1,
            if outcome == "completed" {
                "passed"
            } else {
                "blocked"
            },
            &verification_json,
        )?;
        let snap = k.claim_task_turn(
            Operation {
                key: &format!("claim-{tag}"),
                fence: f,
            },
            "bot",
            &json!([r_id, 0, 1]).to_string(),
            now + 5000,
        )?;
        let mail = snap.target.unwrap();
        let res = snap.result.unwrap();
        Ok((
            Run { version: 2, ..run },
            Lease {
                seq: mail.seq,
                owner: "host",
                generation: mail.lease_generation,
                version: mail.version,
            },
            res,
        ))
    };

    // Part A: 3 consecutive no-progress settlements on the SAME Matter -> 1st & 2nd allowed, 3rd trips ConsecutiveNoProgress!
    let spawn_on_matter = |k: &mut MatterKernelV10,
                           m: &'static str,
                           tag: &str,
                           now: i64,
                           outcome: &str,
                           verification_json: Value|
     -> Result<(Run<'static>, Lease<'static>, ResultRecord)> {
        let r_id: &'static str = Box::leak(format!("r-{tag}").into_boxed_str());
        let s_id = format!("s-{tag}");
        let f = Fence { now, ..F };
        let run = Run {
            matter: m,
            run: r_id,
            epoch: 0,
            version: 1,
        };
        let exists: bool = k.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM matters WHERE scope='w' AND matter_id=?1)",
            [m],
            |r| r.get(0),
        )?;
        if !exists {
            k.initialize_run(
                Operation { key: &format!("init-{tag}"), fence: f },
                &l,
                run,
                &s_id,
                &json!({"deliveryContract":"research_report","executionMode":"read_only","isolation":"none"}),
                50_000,
            )?;
        } else {
            k.db.execute(
                "INSERT INTO matter_session_owners VALUES('w',?1,?2)",
                params![s_id, m],
            )?;
            k.db.execute(
                "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,version,started_at)
                 VALUES(?1,'w',?2,1,?3,0,1,'read_only','none','research_report','{\"deliveryContract\":\"research_report\"}','d','running',1,?4)",
                params![r_id, m, s_id, now],
            )?;
            k.db.execute(
                "INSERT INTO matter_run_leases VALUES(?1,?2,1,?3,60000,'active',?3,0)",
                params![r_id, m, now],
            )?;
            k.db.execute(
                "UPDATE matters SET active_run_id=?1, changed_at=?2 WHERE scope='w' AND matter_id=?3",
                params![r_id, now, m],
            )?;
        }
        let res_id = k.settle_run(
            Operation {
                key: &format!("settle-{tag}"),
                fence: f,
            },
            run,
            Evidence {
                report_digest: &format!("dig-{tag}"),
                commit: None,
                evidence_refs: vec!["proof".into()],
                outcome,
                lease_token: 1,
            },
        )?;
        k.record_verification(
            Operation {
                key: &format!("ver-{tag}"),
                fence: f,
            },
            Run { version: 2, ..run },
            &res_id,
            1,
            if outcome == "completed" {
                "passed"
            } else {
                "blocked"
            },
            &verification_json,
        )?;
        let snap = k.claim_task_turn(
            Operation {
                key: &format!("claim-{tag}"),
                fence: f,
            },
            "bot",
            &json!([r_id, 0, 1]).to_string(),
            now + 5000,
        )?;
        let mail = snap.target.unwrap();
        let res = snap.result.unwrap();
        Ok((
            Run { version: 2, ..run },
            Lease {
                seq: mail.seq,
                owner: "host",
                generation: mail.lease_generation,
                version: mail.version,
            },
            res,
        ))
    };

    for (idx, (outcome, ver)) in [
        ("failed", json!({})),
        (
            "completed",
            json!({"attentionFlags":["zero_tool_execution"]}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let now = 200 + (idx as i64) * 10;
        let (run, lease, res) =
            spawn_on_matter(&mut k, "m-idle", &format!("idle-{idx}"), now, outcome, ver)?;
        let chain = k.evaluate_autonomous_chain("w", "bot", &l, &res)?;
        assert!(!chain.current_progress);
        assert_eq!(chain.effective_idle, (idx as u32) + 1);
        assert!(chain.breaker_reason.is_none());
        k.handoff_settled_to_autonomous_wake(
            Operation {
                key: &format!("handoff-idle-{idx}"),
                fence: Fence { now, ..F },
            },
            AutonomousWakeHandoff {
                bot: "bot",
                logical: &l,
                run,
                lease,
                result_id: &res.result_id,
                result_version: res.version,
                input_id: &format!("auto-wake:idle-{idx}"),
                prompt_text: "No-progress retry",
                evidence_digest: &res.evidence_digest,
                source_progress: chain.current_progress,
                progress_reason: &chain.progress_reason,
                counts_as_idle: chain.counts_as_idle,
                worktree_fingerprint: chain.worktree_fingerprint.as_deref(),
                verification_status: &res.verification_status,
                admission: &admission,
            },
        )?;
        close_breaker_fixture_turns(&mut k, &l, &format!("auto-wake:idle-{idx}"), now)?;
    }

    let (run3, lease3, res3) = spawn_on_matter(
        &mut k,
        "m-idle",
        "idle-2",
        250,
        "completed",
        json!({"attentionFlags":["zero_tool_execution"]}),
    )?;
    let chain3 = k.evaluate_autonomous_chain("w", "bot", &l, &res3)?;
    assert_eq!(chain3.effective_idle, 3);
    assert_eq!(
        chain3.breaker_reason,
        Some(AutonomousBreakerReason::ConsecutiveNoProgress)
    );
    let gate_id = k.trip_autonomous_chain_breaker(
        Operation {
            key: "trip-idle",
            fence: Fence { now: 250, ..F },
        },
        AutonomousBreakerTrip {
            bot: "bot",
            logical: &l,
            run: run3,
            lease: lease3,
            result_id: &res3.result_id,
            result_version: res3.version,
            reason: AutonomousBreakerReason::ConsecutiveNoProgress,
            summary: "连续 3 轮无实质进展，已暂停并挂起拍板卡。",
        },
    )?;
    let (stored_context, card_context): (String, String) = (
        k.db.query_row(
            "SELECT context_md FROM decision_gates WHERE gate_id=?1 AND status='open'",
            [&gate_id],
            |r| r.get(0),
        )?,
        k.db.query_row(
            "SELECT payload_json->>'$.card.contextMd' FROM timeline_outbox
             WHERE entity_kind='decision_gate' AND purpose='card'
               AND payload_json->>'$.card.gateId'=?1",
            [&gate_id],
            |r| r.get(0),
        )?,
    );
    assert_eq!(
        stored_context,
        "连续 3 轮后台任务未取得实质进展，已暂停自动派发下一步，请决定是否重置计数并继续。"
    );
    assert_eq!(card_context, stored_context);
    assert_ne!(stored_context, "autonomous_chain_limit");
    assert!(k.is_autonomous_chain_limit_gate("w", &gate_id)?);

    // Answering the gate resets the watermark to 0!
    k.answer_decision_gate(
        Operation {
            key: "ans-breaker",
            fence: Fence { now: 260, ..F },
        },
        &gate_id,
        1,
        &json!([{"questionId":"autonomous_chain_continue","optionId":"continue_autonomous"}]),
    )?;
    let wake_target = k.read_answered_gate_wake_target("w", &gate_id)?;
    assert!(
        wake_target.is_some(),
        "answered breaker gate must yield Main Bot wake target"
    );

    // Part B: 6 successful hops -> 7th trips TotalChainLimit -> owner message resets to 0!
    for idx in 0..6 {
        let now = 300 + (idx as i64) * 10;
        let (run, lease, res) =
            spawn_and_claim(&mut k, &format!("ok-{idx}"), now, "completed", json!({}))?;
        let chain = k.evaluate_autonomous_chain("w", "bot", &l, &res)?;
        assert!(chain.current_progress);
        assert_eq!(chain.chain_total, idx as u32);
        assert_eq!(chain.effective_idle, 0);
        assert!(chain.breaker_reason.is_none());
        k.handoff_settled_to_autonomous_wake(
            Operation {
                key: &format!("handoff-ok-{idx}"),
                fence: Fence { now, ..F },
            },
            AutonomousWakeHandoff {
                bot: "bot",
                logical: &l,
                run,
                lease,
                result_id: &res.result_id,
                result_version: res.version,
                input_id: &format!("auto-wake:ok-{idx}"),
                prompt_text: "Next hop",
                evidence_digest: &res.evidence_digest,
                source_progress: true,
                progress_reason: &chain.progress_reason,
                counts_as_idle: chain.counts_as_idle,
                worktree_fingerprint: chain.worktree_fingerprint.as_deref(),
                verification_status: &res.verification_status,
                admission: &admission,
            },
        )?;
        close_breaker_fixture_turns(&mut k, &l, &format!("auto-wake:ok-{idx}"), now)?;
    }
    let (_run7, _lease7, res7) = spawn_and_claim(&mut k, "ok-6", 400, "completed", json!({}))?;
    let chain7 = k.evaluate_autonomous_chain("w", "bot", &l, &res7)?;
    assert_eq!(chain7.chain_total, 6);
    assert_eq!(
        chain7.breaker_reason,
        Some(AutonomousBreakerReason::TotalChainLimit)
    );

    // Owner sends a new foreground message -> counter resets to 0 immediately!
    k.enqueue_admitted_input(
        Operation {
            key: "owner-reset",
            fence: Fence { now: 410, ..F },
        },
        &l,
        "owner-msg-2",
        "Keep going!",
        None,
        Some(&admission),
    )?;
    let after_owner = k.evaluate_autonomous_chain("w", "bot", &l, &res7)?;
    assert_eq!(after_owner.chain_total, 0);
    assert!(after_owner.breaker_reason.is_none());

    // Effect-unknown fence blocks eligibility & handoff!
    k.db.execute(
        "UPDATE matter_runs SET state='effect_unknown',version=version+1 WHERE run_id='r'",
        [],
    )?;
    let elig_unk = k.autonomous_wake_eligibility("w", "bot", &l, "m", "missing")?;
    assert!(elig_unk.has_effect_unknown);
    assert!(!elig_unk.eligible());

    // Structural detection covers all 4 branches without schema changes:
    // (1) questionId='autonomous_chain_continue' (verified above),
    // (2) matter_activities payload reason='autonomous_chain_limit',
    // (3) matters.waiting_json reason='autonomous_chain_limit',
    // (4) legacy context_md='autonomous_chain_limit',
    // and returns false for ordinary non-breaker gates.
    {
        let normal_gate = "gate-normal-non-breaker";
        k.db.execute(
            "INSERT INTO decision_gates(
               gate_id,scope,matter_id,expected_matter_version,context_md,questions_json,
               status,answers_json,created_by_run_id,created_at,updated_at,version
             ) VALUES(?1,'w',?2,1,'普通人工确认','[{\"questionId\":\"normal_q\",\"prompt\":\"确认？\",\"options\":[]}]','answered','[]',NULL,'1970-01-01T00:00:00.100Z','1970-01-01T00:00:00.100Z',2)",
            params![normal_gate, &res3.matter_id],
        )?;
        assert!(!k.is_autonomous_chain_limit_gate("w", normal_gate)?);

        let legacy_gate = "gate-legacy-context-md";
        k.db.execute(
            "INSERT INTO decision_gates(
               gate_id,scope,matter_id,expected_matter_version,context_md,questions_json,
               status,answers_json,created_by_run_id,created_at,updated_at,version
             ) VALUES(?1,'w',?2,1,'autonomous_chain_limit','[{\"questionId\":\"legacy_q\",\"prompt\":\"Continue?\",\"options\":[]}]','answered','[]',NULL,'1970-01-01T00:00:00.100Z','1970-01-01T00:00:00.100Z',2)",
            params![legacy_gate, &res3.matter_id],
        )?;
        assert!(k.is_autonomous_chain_limit_gate("w", legacy_gate)?);

        let activity_gate = "gate-activity-reason-only";
        k.db.execute(
            "INSERT INTO decision_gates(
               gate_id,scope,matter_id,expected_matter_version,context_md,questions_json,
               status,answers_json,created_by_run_id,created_at,updated_at,version
             ) VALUES(?1,'w',?2,1,'自定义中文提示','[{\"questionId\":\"custom_q\",\"prompt\":\"继续？\",\"options\":[]}]','answered','[]',NULL,'1970-01-01T00:00:00.100Z','1970-01-01T00:00:00.100Z',2)",
            params![activity_gate, &res3.matter_id],
        )?;
        k.db.execute(
            "INSERT INTO matter_activities(
               activity_id,matter_id,seq,kind,actor_kind,body,payload_json,operation_id,created_at,projection_kind
             ) VALUES('act-breaker-only',?1,99,'decision_asked','host','暂停','{\"gateId\":\"gate-activity-reason-only\",\"reason\":\"autonomous_chain_limit\"}','op-act-only','1970-01-01T00:00:00.100Z',NULL)",
            [&res3.matter_id],
        )?;
        assert!(k.is_autonomous_chain_limit_gate("w", activity_gate)?);

        let waiting_gate = "gate-waiting-json-only";
        let sibling_matter_id: String = k.db.query_row(
            "SELECT matter_id FROM matters WHERE scope='w' AND matter_id<>?1 LIMIT 1",
            [&res3.matter_id],
            |r| r.get(0),
        )?;
        k.db.execute(
            "UPDATE matters SET status='waiting', waiting_json='{\"gateId\":\"gate-waiting-json-only\",\"reason\":\"autonomous_chain_limit\"}' WHERE matter_id=?1",
            [&sibling_matter_id],
        )?;
        assert!(k.is_autonomous_chain_limit_gate("w", waiting_gate)?);
    }
    Ok(())
}

#[test]
fn r35_settlement_pages_resolve_only_the_matching_result_without_rewriting_history() -> Result<()> {
    let (_dir, mut k, _) = fixture()?;
    let result = k.settle_run(op("finish"), R, evidence("a"))?;
    let read = crate::matter::MatterRead {
        db: &k.db,
        scope: F.workspace,
        version: 10,
    };
    for rows in [
        read.activities(R.matter, 0, 50).unwrap(),
        read.activities_before(R.matter, 100, 50).unwrap(),
    ] {
        let settled = rows.iter().find(|row| row.kind == "settle").unwrap();
        assert_eq!(settled.payload["ref"], result);
        assert_eq!(settled.payload["runId"], R.run);
        assert!(
            rows.iter()
                .filter(|row| row.kind != "settle")
                .all(|row| row.payload["runId"].is_null())
        );
    }
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_activities WHERE kind='run_settled' AND json_type(payload_json,'$.runId') IS NULL"
        ),
        1
    );
    Ok(())
}

#[test]
fn r42_item723_breaker_contracts_scoping_interruptions_and_r38_reset() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    let admission = test_admission();
    k.enqueue_admitted_input(
        Operation {
            key: "r42-owner-1",
            fence: Fence { now: 10, ..F },
        },
        &l,
        "owner-r42-1",
        "Start investigation",
        None,
        Some(&admission),
    )?;
    close_breaker_fixture_turns(&mut k, &l, "owner-r42-1", 10)?;

    let create_matter = |k: &mut MatterKernelV10,
                         mid: &str,
                         num: i64,
                         contract: &str|
     -> Result<()> {
        k.db.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,created_at,changed_at)
             VALUES(?1,'w','bot',?2,?3,1,'{\"title\":\"R42\"}','in_progress',?4,10,10)",
            params![mid, l, num, contract],
        )?;
        Ok(())
    };

    let mut run_seq = 0i64;
    let mut spawn_result = |k: &mut MatterKernelV10,
                            mid: &str,
                            contract: &str,
                            now: i64,
                            outcome: &str,
                            vstatus: &str,
                            ver: Value,
                            report_tag: &str|
     -> Result<(Run<'static>, Lease<'static>, ResultRecord)> {
        run_seq += 1;
        let sid: &'static str = Box::leak(format!("r42-s-{run_seq}").into_boxed_str());
        let rid: &'static str = Box::leak(format!("r42-r-{run_seq}").into_boxed_str());
        let mid_static: &'static str = Box::leak(mid.to_owned().into_boxed_str());
        let f = Fence { now, ..F };
        k.db.execute(
            "INSERT INTO matter_session_owners VALUES('w',?1,?2)",
            params![sid, mid],
        )?;
        let mode = if contract == "research_report" {
            "read_only"
        } else {
            "write"
        };
        let contract_json = json!({"deliveryContract": contract}).to_string();
        k.db.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,version,started_at)
             VALUES(?1,'w',?2,1,?3,0,1,?4,'none',?5,?6,'d','running',1,?7)",
            params![rid, mid, sid, mode, contract, contract_json, now],
        )?;
        k.db.execute(
            "INSERT INTO matter_run_leases VALUES(?1,?2,1,?3,60000,'active',?3,0)",
            params![rid, mid, now],
        )?;
        k.db.execute(
            "UPDATE matters SET active_run_id=?1, changed_at=?2 WHERE scope='w' AND matter_id=?3",
            params![rid, now, mid],
        )?;
        let run = Run {
            matter: mid_static,
            run: rid,
            epoch: 0,
            version: 1,
        };
        let res_id = k.settle_run(
            Operation {
                key: &format!("r42-settle-{run_seq}"),
                fence: f,
            },
            run,
            Evidence {
                report_digest: report_tag,
                commit: None,
                evidence_refs: vec![format!("ev:{report_tag}")],
                outcome,
                lease_token: 1,
            },
        )?;
        if ver != json!({}) || vstatus != "pending" {
            k.record_verification(
                Operation {
                    key: &format!("r42-ver-{run_seq}"),
                    fence: f,
                },
                Run { version: 2, ..run },
                &res_id,
                1,
                vstatus,
                &ver,
            )?;
        }
        let snap = k.claim_task_turn(
            Operation {
                key: &format!("r42-claim-{run_seq}"),
                fence: f,
            },
            "bot",
            &json!([rid, 0, 1]).to_string(),
            now + 5000,
        )?;
        let mail = snap.target.unwrap();
        let res = snap.result.unwrap();
        Ok((
            Run { version: 2, ..run },
            Lease {
                seq: mail.seq,
                owner: "host",
                generation: mail.lease_generation,
                version: mail.version,
            },
            res,
        ))
    };

    // Case 1: research_report with partial_execution_with_denials & new reports -> ALWAYS progress!
    create_matter(&mut k, "m-ro", 61, "research_report")?;
    for idx in 0..3 {
        let now = 100 + idx * 10;
        let (run, lease, res) = spawn_result(
            &mut k,
            "m-ro",
            "research_report",
            now,
            "completed",
            "passed",
            json!({"attentionFlags":["partial_execution_with_denials"]}),
            &format!("ro-report-{idx}"),
        )?;
        let chain = k.evaluate_autonomous_chain("w", "bot", &l, &res)?;
        assert!(chain.current_progress, "round {idx} must count as progress");
        assert_eq!(chain.progress_reason, "ok");
        assert_eq!(chain.effective_idle, 0);
        assert!(chain.breaker_reason.is_none());
        k.handoff_settled_to_autonomous_wake(
            Operation {
                key: &format!("ro-handoff-{idx}"),
                fence: Fence { now, ..F },
            },
            AutonomousWakeHandoff {
                bot: "bot",
                logical: &l,
                run,
                lease,
                result_id: &res.result_id,
                result_version: res.version,
                input_id: &format!("auto-wake:ro-{idx}"),
                prompt_text: "next",
                evidence_digest: &res.evidence_digest,
                source_progress: chain.current_progress,
                progress_reason: &chain.progress_reason,
                counts_as_idle: chain.counts_as_idle,
                worktree_fingerprint: chain.worktree_fingerprint.as_deref(),
                verification_status: &res.verification_status,
                admission: &admission,
            },
        )?;
        close_breaker_fixture_turns(&mut k, &l, &format!("auto-wake:ro-{idx}"), now)?;
    }

    // Case 2: code_patch with 0 commits + changed worktreeFacts dirty fingerprint -> progress!
    create_matter(&mut k, "m-patch", 62, "code_patch")?;
    let (r_p1, l_p1, res_p1) = spawn_result(
        &mut k,
        "m-patch",
        "code_patch",
        200,
        "completed",
        "passed",
        json!({
            "attentionFlags": ["partial_execution_with_denials", "uncommitted_worktree_changes"],
            "worktreeFacts": { "aheadCommits": 0, "dirtyCount": 1, "untrackedCount": 0, "changedFiles": ["a.rs"] }
        }),
        "same-report",
    )?;
    let c_p1 = k.evaluate_autonomous_chain("w", "bot", &l, &res_p1)?;
    assert!(c_p1.current_progress);
    k.handoff_settled_to_autonomous_wake(
        Operation {
            key: "patch-handoff-1",
            fence: Fence { now: 200, ..F },
        },
        AutonomousWakeHandoff {
            bot: "bot",
            logical: &l,
            run: r_p1,
            lease: l_p1,
            result_id: &res_p1.result_id,
            result_version: res_p1.version,
            input_id: "auto-wake:patch-1",
            prompt_text: "next",
            evidence_digest: &res_p1.evidence_digest,
            source_progress: c_p1.current_progress,
            progress_reason: &c_p1.progress_reason,
            counts_as_idle: c_p1.counts_as_idle,
            worktree_fingerprint: c_p1.worktree_fingerprint.as_deref(),
            verification_status: &res_p1.verification_status,
            admission: &admission,
        },
    )?;
    close_breaker_fixture_turns(&mut k, &l, "auto-wake:patch-1", 200)?;
    // Same report_digest, still 0 commits, but worktree changed from a.rs -> a.rs + b.rs -> STILL progress!
    let (r_p2, l_p2, res_p2) = spawn_result(
        &mut k,
        "m-patch",
        "code_patch",
        210,
        "completed",
        "passed",
        json!({
            "attentionFlags": ["uncommitted_worktree_changes"],
            "worktreeFacts": { "aheadCommits": 0, "dirtyCount": 2, "untrackedCount": 0, "changedFiles": ["a.rs", "b.rs"] }
        }),
        "same-report",
    )?;
    let c_p2 = k.evaluate_autonomous_chain("w", "bot", &l, &res_p2)?;
    assert!(c_p2.current_progress);
    assert_eq!(c_p2.effective_idle, 0);

    k.commit_finalization(
        Operation {
            key: "finish-r_p2",
            fence: Fence { now: 210, ..F },
        },
        r_p2,
        &res_p2.result_id,
        res_p2.version,
        l_p2,
        &Conclusion {
            status: "completed",
            summary: Some("Fixture result reviewed."),
            error: None,
            action: None,
        },
    )?;

    // Case 3: Cross-Matter isolation (#A and #B idle do NOT contaminate #C!).
    // Reset L's TotalChainLimit watermark first so we isolate ConsecutiveNoProgress from TotalChainLimit.
    k.enqueue_admitted_input(
        Operation {
            key: "r42-owner-case3",
            fence: Fence { now: 250, ..F },
        },
        &l,
        "owner-r42-case3",
        "Check cross-matter isolation",
        None,
        Some(&admission),
    )?;
    close_breaker_fixture_turns(&mut k, &l, "owner-r42-case3", 250)?;
    create_matter(&mut k, "m-a", 63, "code_patch")?;
    create_matter(&mut k, "m-b", 64, "code_patch")?;
    create_matter(&mut k, "m-c", 65, "code_patch")?;
    for (idx, mid) in ["m-a", "m-b"].into_iter().enumerate() {
        let now = 300 + (idx as i64) * 10;
        let (run, lease, res) = spawn_result(
            &mut k,
            mid,
            "code_patch",
            now,
            "completed",
            "passed",
            json!({"attentionFlags":["zero_tool_execution"]}),
            &format!("idle-{mid}"),
        )?;
        let chain = k.evaluate_autonomous_chain("w", "bot", &l, &res)?;
        assert_eq!(chain.effective_idle, 1);
        assert!(chain.breaker_reason.is_none());
        k.handoff_settled_to_autonomous_wake(
            Operation {
                key: &format!("cross-handoff-{idx}"),
                fence: Fence { now, ..F },
            },
            AutonomousWakeHandoff {
                bot: "bot",
                logical: &l,
                run,
                lease,
                result_id: &res.result_id,
                result_version: res.version,
                input_id: &format!("auto-wake:cross-{idx}"),
                prompt_text: "next",
                evidence_digest: &res.evidence_digest,
                source_progress: chain.current_progress,
                progress_reason: &chain.progress_reason,
                counts_as_idle: chain.counts_as_idle,
                worktree_fingerprint: chain.worktree_fingerprint.as_deref(),
                verification_status: &res.verification_status,
                admission: &admission,
            },
        )?;
        close_breaker_fixture_turns(&mut k, &l, &format!("auto-wake:cross-{idx}"), now)?;
    }
    let (rc, lc, res_c) = spawn_result(
        &mut k,
        "m-c",
        "code_patch",
        330,
        "completed",
        "passed",
        json!({"attentionFlags":["zero_tool_execution"]}),
        "idle-m-c",
    )?;
    let chain_c = k.evaluate_autonomous_chain("w", "bot", &l, &res_c)?;
    assert_eq!(
        chain_c.effective_idle, 1,
        "#C must NOT inherit #A/#B idle count"
    );
    assert!(chain_c.breaker_reason.is_none());

    k.commit_finalization(
        Operation {
            key: "finish-rc",
            fence: Fence { now: 330, ..F },
        },
        rc,
        &res_c.result_id,
        res_c.version,
        lc,
        &Conclusion {
            status: "completed",
            summary: Some("Fixture result reviewed."),
            error: None,
            action: None,
        },
    )?;

    // Case 4: Same Matter 3 consecutive identical evidence_digest -> trips ConsecutiveNoProgress!
    // Reset watermark first via owner foreground message.
    k.enqueue_admitted_input(
        Operation {
            key: "r42-owner-2",
            fence: Fence { now: 350, ..F },
        },
        &l,
        "owner-r42-2",
        "Fresh start",
        None,
        Some(&admission),
    )?;
    close_breaker_fixture_turns(&mut k, &l, "owner-r42-2", 350)?;
    create_matter(&mut k, "m-dup", 66, "research_report")?;
    for idx in 0..3 {
        let now = 400 + idx * 10;
        let (run, lease, res) = spawn_result(
            &mut k,
            "m-dup",
            "research_report",
            now,
            "completed",
            "passed",
            json!({}),
            "identical-report",
        )?;
        let chain = k.evaluate_autonomous_chain("w", "bot", &l, &res)?;
        if idx == 0 {
            // Round 0 is the baseline, then simulate 3 repeated idle rounds below.
            assert!(chain.current_progress);
        } else {
            assert!(!chain.current_progress);
            assert_eq!(chain.progress_reason, "repeated_identical_result");
            assert_eq!(chain.effective_idle, idx as u32);
        }
        k.handoff_settled_to_autonomous_wake(
            Operation {
                key: &format!("dup-handoff-{idx}"),
                fence: Fence { now, ..F },
            },
            AutonomousWakeHandoff {
                bot: "bot",
                logical: &l,
                run,
                lease,
                result_id: &res.result_id,
                result_version: res.version,
                input_id: &format!("auto-wake:dup-{idx}"),
                prompt_text: "repeat",
                evidence_digest: &res.evidence_digest,
                source_progress: chain.current_progress,
                progress_reason: &chain.progress_reason,
                counts_as_idle: chain.counts_as_idle,
                worktree_fingerprint: chain.worktree_fingerprint.as_deref(),
                verification_status: &res.verification_status,
                admission: &admission,
            },
        )?;
        close_breaker_fixture_turns(&mut k, &l, &format!("auto-wake:dup-{idx}"), now)?;
    }
    let (r_dup3, l_dup3, res_dup3) = spawn_result(
        &mut k,
        "m-dup",
        "research_report",
        440,
        "completed",
        "passed",
        json!({}),
        "identical-report",
    )?;
    let chain_dup3 = k.evaluate_autonomous_chain("w", "bot", &l, &res_dup3)?;
    assert_eq!(chain_dup3.effective_idle, 3);
    assert_eq!(chain_dup3.progress_reason, "repeated_identical_result");
    assert_eq!(
        chain_dup3.matter_prior_idle_reasons,
        vec!["repeated_identical_result", "repeated_identical_result"]
    );
    assert_eq!(
        chain_dup3.breaker_reason,
        Some(AutonomousBreakerReason::ConsecutiveNoProgress)
    );

    k.commit_finalization(
        Operation {
            key: "finish-r_dup3",
            fence: Fence { now: 440, ..F },
        },
        r_dup3,
        &res_dup3.result_id,
        res_dup3.version,
        l_dup3,
        &Conclusion {
            status: "completed",
            summary: Some("Fixture result reviewed."),
            error: None,
            action: None,
        },
    )?;

    // Case 10: Non-idle interruptions NEVER increment ConsecutiveNoProgress or trip breaker!
    create_matter(&mut k, "m-int", 67, "code_patch")?;
    for (idx, (outcome, vstatus, code, expected)) in [
        (
            "interrupted",
            "skipped",
            "engine_interrupted",
            "engine_interrupted",
        ),
        ("interrupted", "skipped", "host_shutdown", "host_shutdown"),
        (
            "interrupted",
            "skipped",
            "host_handoff_replaced",
            "host_handoff_replaced",
        ),
        (
            "interrupted",
            "skipped",
            "host_lease_takeover",
            "host_lease_takeover",
        ),
        ("failed", "skipped", "lease_lost", "lease_lost"),
        (
            "failed",
            "skipped",
            "authority_changed",
            "authority_changed",
        ),
        (
            "failed",
            "skipped",
            "approval_interleaved",
            "approval_interleaved",
        ),
        ("failed", "skipped", "approval_expired", "approval_expired"),
        (
            "completed",
            "infra_unavailable",
            "infra_unavailable",
            "infra_unavailable",
        ),
        ("cancelled", "skipped", "user_cancelled", "user_cancelled"),
    ]
    .into_iter()
    .enumerate()
    {
        let (ri, li, res_i) = spawn_result(
            &mut k,
            "m-int",
            "code_patch",
            500 + (idx as i64) * 10,
            outcome,
            vstatus,
            json!({"failureReasonCode": code}),
            &format!("int-{idx}"),
        )?;
        let chain_i = k.evaluate_autonomous_chain("w", "bot", &l, &res_i)?;
        assert!(!chain_i.counts_as_idle, "{code} must not count as idle");
        assert_eq!(chain_i.effective_idle, 0);
        assert_eq!(chain_i.interrupted_reason.as_deref(), Some(expected));
        assert!(chain_i.breaker_reason.is_none());
        k.commit_finalization(
            Operation {
                key: &format!("r42-int-fin-{idx}"),
                fence: Fence {
                    now: 500 + (idx as i64) * 10,
                    ..F
                },
            },
            ri,
            &res_i.result_id,
            res_i.version,
            li,
            &Conclusion {
                status: "no_reply",
                summary: None,
                error: None,
                action: None,
            },
        )?;
    }

    // Case 6: Unbound main-chat message does NOT clear matters.retry_idle; bound reply DOES (ADR 163 r38)!
    create_matter(&mut k, "m-retry", 68, "code_patch")?;
    k.db.execute(
        "UPDATE matters SET retry_idle=3 WHERE scope='w' AND matter_id='m-retry'",
        [],
    )?;
    k.enqueue_admitted_input(
        Operation {
            key: "r42-unbound-msg",
            fence: Fence { now: 700, ..F },
        },
        &l,
        "owner-unbound",
        "Unbound chat",
        None,
        Some(&admission),
    )?;
    let retry_after_unbound: i64 = k.db.query_row(
        "SELECT retry_idle FROM matters WHERE scope='w' AND matter_id='m-retry'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(retry_after_unbound, 3);

    k.enqueue_admitted_input(
        Operation {
            key: "r42-bound-msg",
            fence: Fence { now: 710, ..F },
        },
        &l,
        "owner-bound",
        "Reply bound to #68",
        Some(TaskInput {
            bot: "bot",
            matter: "m-retry",
            surface: "main_chat",
            expected_version: None,
        }),
        Some(&admission),
    )?;
    let retry_after_bound: i64 = k.db.query_row(
        "SELECT retry_idle FROM matters WHERE scope='w' AND matter_id='m-retry'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(retry_after_bound, 0);
    Ok(())
}

#[test]
fn item735_worker_title_persists_without_ddl_or_touching_frozen_contract() -> Result<()> {
    let (_dir, k, l) = fixture()?;
    k.db.execute(
        "INSERT INTO matters VALUES('m735','w','bot',?1,735,1,'{\"title\":\"总任务书\",\"goal\":\"g\",\"doneMeans\":\"d\"}','in_progress','research_report',0,0,1,100,100,0,NULL,NULL,NULL,NULL)",
        [&l],
    )?;
    k.db.execute(
        "INSERT INTO matter_session_owners VALUES('w','s735','m735')",
        [],
    )?;
    let contract_json = r#"{"executionMode":"read_only","isolation":"none"}"#;
    k.db.execute(
        "INSERT INTO matter_runs VALUES('r735','w','m735',1,'s735',0,1,'read_only','none','research_report',?1,'digest-735','running',1,100,NULL)",
        [contract_json],
    )?;
    k.db.execute(
        "INSERT INTO run_resources VALUES('r735',1,'none',NULL,'{\"workerTitle\":\"核查四引擎只读工具平权\",\"instruction\":\"fallback\"}')",
        [],
    )?;
    k.db.execute(
        "INSERT INTO worker_checkpoints VALUES('r735','plan-matter-735',1,'{\"workerTitle\":\"核查四引擎只读工具平权\",\"instruction\":\"fallback\"}','{\"phase\":\"running\"}',100)",
        [],
    )?;
    // Second run mimics a legacy row without `workerTitle`, ensuring NULL-safe projection & rawInstruction fallback.
    k.db.execute(
        "INSERT INTO matter_session_owners VALUES('w','s735-old','m735')",
        [],
    )?;
    k.db.execute(
        "INSERT INTO matter_runs VALUES('r735-old','w','m735',1,'s735-old',1,2,'read_only','none','research_report',?1,'digest-735','settled',1,50,80)",
        [contract_json],
    )?;
    k.db.execute(
        "INSERT INTO run_resources VALUES('r735-old',1,'none',NULL,'{\"instruction\":\"Objective: 旧任务首句说明\"}')",
        [],
    )?;
    // Updating workerTitle in mutable JSON tables must NOT change contract_digest or trip frozen_run.
    k.db.execute(
        "UPDATE run_resources SET resource_json=json_set(resource_json,'$.workerTitle','核查四引擎只读 Git 平权') WHERE run_id='r735'",
        [],
    )?;
    k.db.execute(
        "UPDATE worker_checkpoints SET resume_json=json_set(resume_json,'$.workerTitle','核查四引擎只读 Git 平权') WHERE run_id='r735'",
        [],
    )?;
    super::apply_compat_schema(&k.db)?;
    let (digest, wt_new): (String, Option<String>) = k.db.query_row(
        "SELECT contract_digest, document->>'workerTitle' FROM run_documents WHERE run_id='r735'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(digest, "digest-735");
    assert_eq!(wt_new.as_deref(), Some("核查四引擎只读 Git 平权"));

    let (wt_old, raw_old): (Option<String>, Option<String>) = k.db.query_row(
        "SELECT document->>'workerTitle', document->>'rawInstruction' FROM run_documents WHERE run_id='r735-old'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(wt_old, None);
    assert_eq!(raw_old.as_deref(), Some("Objective: 旧任务首句说明"));
    Ok(())
}

#[test]
fn foreground_crash_fences_only_unreceipted_writes() -> Result<()> {
    for (capability, terminal, expected) in [
        ("", false, false),
        ("codex.webSearch", false, false),
        ("claude.Read", false, false),
        ("acp.read", false, false),
        ("local.file.read", false, false),
        ("external", false, true),
        ("external", true, false),
        ("local.file.write", false, true),
    ] {
        let home = tempfile::tempdir()?;
        let mut k = MatterKernelV10::open_live(home.path())?;
        let l = k.initialize_workspace(F, 10000, "bot")?;
        let attempt = k.admit_foreground(ForegroundSubmission {
            workspace: "w",
            bot: "bot",
            logical: &l,
            generation: 0,
            input: "in",
            text: "hello",
            question: None,
            admission: Some(&test_admission()),
            now: F.now,
        })?;
        assert!(k.commit_next_timeline_item(F, &l)?.is_some());
        let mut a = k.claim_next_due_input(op("claim"), &l, 200)?.unwrap();
        k.transition_attempt(op("running"), &attempt, a.version, Transition::Running("t"))?;
        a.version += 1;
        let c = ForegroundExecution {
            fence: F,
            bot: "bot",
            logical: &l,
            generation: 0,
            attempt: &attempt,
            turn: "t",
            lease_generation: a.lease_generation,
        };
        k.check_foreground_tool(c)?;

        if !capability.is_empty() {
            for done in [false, true].into_iter().take(if terminal { 2 } else { 1 }) {
                k.record_foreground_transport(c,&json!({"kind":"execution_progress","turnId":"t",
                    "id":format!("effect:case:{done}"),"externalToolKey":"case","capabilityId":capability,"terminal":done}))?;
            }
        }
        let later = Fence { now: 400, ..F };
        let op = |key| Operation { fence: later, key };
        assert_eq!(k.reclaim_expired_leases_batch(op("recover"), 10)?.inputs, 1);
        let snap = k.read_bot_projection_snapshot("w", "bot", &l, None, 32)?;
        let row = &snap.attempts[0];
        assert_eq!(
            row.state,
            if expected { "effect_unknown" } else { "failed" },
            "{capability}"
        );
        if expected {
            assert!(matches!(
                k.skip_unknown_foreground(
                    op("forbidden-retry"),
                    "bot",
                    &l,
                    row,
                    Some(|_: &InputAdmission| true),
                    "execution_not_proven"
                ),
                Err(Error::Invalid)
            ));
            k.skip_unknown_foreground(
                op("confirm"),
                "bot",
                &l,
                row,
                None::<fn(&InputAdmission) -> bool>,
                "execution_not_proven",
            )?;
            k.skip_unknown_foreground(
                op("confirm"),
                "bot",
                &l,
                row,
                None::<fn(&InputAdmission) -> bool>,
                "execution_not_proven",
            )?;
            assert!(k.foreground_closed("w", "bot", &l, &attempt)?);
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM turn_attempts WHERE state='queued'"
                ),
                0
            );
            // An explicit acknowledgement never manufactures a retry. A
            // subsequent, independently authored input must still be admitted.
            assert!(
                k.claim_next_due_input(op("empty-after-confirm"), &l, 800)?
                    .is_none()
            );
        }
        {
            k.admit_foreground(ForegroundSubmission {
                workspace: "w",
                bot: "bot",
                logical: &l,
                generation: 0,
                input: "next",
                text: "next",
                question: None,
                admission: Some(&test_admission()),
                now: later.now,
            })?;
            while k.commit_next_timeline_item(later, &l)?.is_some() {}
        }
        assert!(k.claim_next_due_input(op("next-claim"), &l, 800)?.is_some());
    }
    Ok(())
}

#[test]
fn worker_reader_expiry_is_interrupted_once_with_mail_and_no_replay() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut k = MatterKernelV10::open_isolated(dir.path())?;
    let logical = k.initialize_workspace(F, 10000, "bot")?;
    k.initialize_run(op("create"),&logical,R,"s",&json!({"deliveryContract":"research_report","executionMode":"read_only","isolation":"none"}),10)?;
    let later = |key| Operation {
        fence: Fence { now: 120, ..F },
        key,
    };
    assert_eq!(k.reclaim_expired_leases_batch(later("expiry"), 32)?.runs, 1);
    assert_eq!(k.reclaim_expired_leases_batch(later("again"), 32)?.runs, 0);
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_results WHERE execution_outcome='interrupted' AND verification_status='skipped'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE state='pending' AND kind='settled'"
        ),
        1
    );
    assert!(k.settle_run(later("late"), R, evidence("late")).is_err());
    Ok(())
}
#[test]
fn expired_settlement_claim_only_requeues_before_transport_dispatch() -> Result<()> {
    for dispatched in [false, true] {
        let (_dir, mut k, _) = fixture()?;
        let id = k.settle_reviewed(
            op("finish"),
            R,
            evidence("report"),
            Some(("passed", &json!({"ok":true}))),
        )?;
        let r = Run { version: 2, ..R };
        k.claim_finalization(op("claim"), r, &id, 2, 110)?;
        k.mark_local_wake_claim(F, "r", 0, 1, 1)?;
        if dispatched {
            let key = hash(json!(["r", 0, 1, 1]).to_string().as_bytes());
            k.db.execute("INSERT INTO control_operations VALUES('w','task-transport',?,'task_turn','digest','unknown','m',NULL,100)",[key])?;
        }
        let later = |key| Operation {
            fence: Fence { now: 120, ..F },
            key,
        };
        assert_eq!(k.reclaim_expired_leases_batch(later("expiry"), 32)?.mail, 1);
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM worker_mailbox WHERE state='unknown'"
            ),
            i64::from(dispatched)
        );
        assert_eq!(
            k.claim_finalization(later("reclaim"), r, &id, 4, 200)
                .is_ok(),
            !dispatched
        );
    }
    Ok(())
}

#[test]
fn unstarted_reader_cannot_leave_an_unknown_write_effect() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut k = MatterKernelV10::open_isolated(dir.path())?;
    let logical = k.initialize_workspace(F, 10000, "bot")?;
    k.initialize_run(op("create"), &logical, R, "s",
        &json!({"deliveryContract":"research_report","executionMode":"read_only","isolation":"none"}), 10)?;
    k.db.execute_batch(
        "UPDATE matter_runs SET state='reserved', started_at=NULL; DELETE FROM matter_run_leases",
    )?;
    let receipt = k.retain_unknown_execution(op("unconfirmed"), R)?;
    assert_eq!(k.retain_unknown_execution(op("unconfirmed"), R)?, receipt);
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM matter_results WHERE execution_outcome='interrupted'"
        ),
        1
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM worker_mailbox WHERE kind='settled'"
        ),
        1
    );
    Ok(())
}

#[test]
fn handoff_does_not_omit_pending_answers_or_cross_an_input_fence() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    let h = k.foreground_head("w", "bot", &l)?;
    let append = |k: &MatterKernelV10, key: &str| {
        v10_timeline::enqueue(&k.db, F, &l, "attempt", key, "answer", &json!({"text":key}))
    };
    append(&k, "issued")?;
    k.commit_next_timeline_item(F, &l)?;
    append(&k, "completed")?;
    let current = v10_timeline::enqueue(
        &k.db,
        F,
        &l,
        "input",
        "current",
        "input",
        &json!({"text":"current"}),
    )?;
    let read = |k: &MatterKernelV10| {
        k.read_handoff_history("w", "bot", &l, h.generation, Some(&current), |item| {
            Ok(Some(item["payload"]["text"].clone()))
        })
        .map(|h| h.rows)
    };
    assert!(read(&k).is_err());
    k.prepare_handoff_history(F, "bot", &l, h.generation, Some(&current))?;
    assert_eq!(read(&k)?, vec!["issued", "completed"]);
    assert_eq!(k.commit_next_timeline_item(F, &l)?, Some(current));
    Ok(())
}

#[test]
fn handoff_history_pages_to_the_boundary_and_checks_the_oldest_record() -> Result<()> {
    let (dir, mut k, l) = fixture()?;
    let add = |k: &mut MatterKernelV10, i: i64| -> Result<String> {
        let payload = json!({"message":{"kind":"agent_reply","role":"assistant","content":format!("case-{i:03}")}});
        let id = v10_timeline::enqueue(
            &k.db,
            F,
            &l,
            "attempt",
            &format!("case{i}"),
            "answer",
            &payload,
        )?;
        assert_eq!(k.commit_next_timeline_item(F, &l)?, Some(id.clone()));
        Ok(id)
    };
    add(&mut k, 0)?;
    let before = k.foreground_head("w", "bot", &l)?;
    let head = k.rotate_foreground(op("reset"), "bot", &l, before.revision, "a", None)?;
    while k.commit_next_timeline_item(F, &l)?.is_some() {}
    for i in 1..=107 {
        add(&mut k, i)?;
    }
    let current = add(&mut k, 108)?;
    let read = |generation, cursor| {
        k.read_handoff_history("w", "bot", &l, generation, cursor, |item| {
            Ok(Some(item["payload"]["message"]["content"].clone()))
        })
        .map(|h| h.rows)
    };
    let history = read(head.generation, Some(&current))?;
    assert_eq!(history.len(), 107);
    assert_eq!(history[0], "case-001");
    assert_eq!(history[106], "case-107");
    assert!(matches!(read(0, None), Err(Error::Fenced)));
    assert_eq!(read(head.generation, None)?.len(), 108);
    let path = dir.path().join(hash(l.as_bytes())).join("0.jsonl");
    let raw = fs::read_to_string(&path)?;
    fs::write(path, raw.replace("case-001", "case-999"))?;
    assert!(matches!(
        read(head.generation, Some(&current)),
        Err(Error::DigestConflict)
    ));
    Ok(())
}

#[test]
fn v10_timeline_raw_payload_matches_outbox_index_window_and_snapshot() -> Result<()> {
    let (dir, mut k, l) = fixture()?;
    for (i, rate) in [0.9286332301022401, 0.25].into_iter().enumerate() {
        let payload = json!({"message":{"kind":"agent_turn","meta":{"runtimeContextUsage":{"cacheHitRate":rate}},"nested":[null,{"array":[null,9e-26,-0.0,u64::MAX,"汉字\n\""]}]}});
        let id = v10_timeline::enqueue(
            &k.db,
            F,
            &l,
            "attempt",
            &format!("case{i}"),
            "answer",
            &payload,
        )?;
        assert!(matches!(k.append(F, &l, true), Err(Error::Unknown)));
        assert_eq!(k.commit_next_timeline_item(F, &l)?, Some(id.clone()));
        k.verify_all_segments(F, &l)?;
        let expected = payload.to_string();
        let (original,digest):(String,String)=k.db.query_row("SELECT payload_json,i.payload_digest FROM timeline_outbox t JOIN message_index i ON i.message_id=t.deterministic_message_id WHERE message_id=?",[&id],|r|Ok((r.get(0)?,r.get(1)?)))?;
        assert_eq!(original, expected);
        assert_eq!(digest, hash(expected.as_bytes()));
        assert_eq!(
            k.read_conversation_window("w", "bot", &l, None, 1)?
                .messages[0]["id"],
            id
        );
        assert_eq!(
            k.interaction_snapshot("w", "bot", &l, None)?.message(&id)?["digest"],
            digest
        );
    }
    let path = dir.path().join(hash(l.as_bytes())).join("0.jsonl");
    let raw = fs::read_to_string(&path)?;
    assert!(raw.contains("0.9286332301022401"));
    fs::write(
        &path,
        raw.replace("0.9286332301022401", "0.9286332301022402"),
    )?;
    assert!(k.read_logical_timeline_page("w", &l, None, 1).is_ok());
    for limit in [1, 2, 100] {
        assert!(matches!(
            k.read_logical_timeline_page("w", &l, Some(2), limit),
            Err(Error::DigestConflict)
        ))
    }
    assert!(matches!(
        k.verify_all_segments(F, &l),
        Err(Error::DigestConflict)
    ));
    for body in [r#"{"x":0,"x":1}"#, "1e999", "null null", "[", "NaN"] {
        assert!(timeline_bytes::line("id", &l, 1, &hash(body.as_bytes()), body).is_err());
    }
    Ok(())
}

mod desktop_retry;
mod main_chat_end;
