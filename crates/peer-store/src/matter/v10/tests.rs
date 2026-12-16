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
        upgrade_v9_to_v10_candidate(Some(&source), &dir.path().join("candidate.sqlite"))?;
        assert_eq!(count(&db, "PRAGMA user_version"), i64::from(v));
        let k = MatterKernelV10::open_isolated(dir.path())?;
        assert_eq!(count(&k.db, "SELECT count(*) FROM matters JOIN matter_runs ON active_run_id=run_id JOIN matter_numbers
          USING(scope)"), 1);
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
    db.execute_batch("PRAGMA user_version=11")?;
    assert!(matches!(
        upgrade_v9_to_v10_candidate(Some(&source), &dest),
        Err(Error::Version(11))
    ));
    assert!(!dest.exists());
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
    let a = k.enqueue_input(op("a"), &l, "i", "hi")?;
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
    let d = k.retry_attempt(op("d"), &c, 5)?;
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
            "SELECT count(*) FROM turn_attempts WHERE timeline_message_id=input_ref"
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
    upgrade::validate(&k.db)
}
