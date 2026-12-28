//! W3. Pause at the boundary itself. Timeouts only bound a broken fixture.
use super::*;
use std::sync::atomic::AtomicUsize;

const LIMIT: Duration = Duration::from_secs(60);

fn pause(hook: &Mutex<Option<Box<dyn FnOnce() + Send>>>) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered, inside) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    *hook.lock().unwrap() = Some(Box::new(move || {
        entered.send(()).unwrap();
        wait.recv_timeout(LIMIT).unwrap();
    }));
    (inside, resume)
}

fn cold(actor: &MatterActor) -> Connection {
    Connection::open_with_flags(actor.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

fn revision(actor: &MatterActor) -> i64 {
    cold(actor)
        .query_row(
            "SELECT projection_seq FROM workspace_writer WHERE workspace_id='scope'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

const ADVANCE: &str =
    "UPDATE workspace_writer SET projection_seq=projection_seq+1 WHERE workspace_id='scope'";

#[test]
fn r5_accept_ce1_129_retained_shutdown_writers_must_not_evict_live_unique_writer() {
    let _lock = ACTOR_HOOK_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _hooks = ActorTestHookGuard;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("hero");
    seed_actor_fixture(&home, "scope", 1);
    let hero = MatterActor::open(&home).unwrap();
    assert_eq!(write_heartbeat(&hero, "r-0", 8001), Ok(8001));
    let churn = |prefix: &str, retain: bool| {
        let mut held = Vec::new();
        for i in 1..=129 {
            let dir = tmp.path().join(format!("{prefix}-{i}"));
            seed_actor_fixture(&dir, "scope", 1);
            let actor = MatterActor::open(&dir).unwrap();
            actor.shutdown();
            if retain {
                held.push(actor);
            }
            if i >= 127 {
                assert_eq!(write_heartbeat(&hero, "r-0", 8000 + i), Ok(8000 + i));
                assert!(hero.snapshot().data_version >= 0);
            }
        }
        held
    };
    assert!(churn("released", false).is_empty());
    let old_home = tmp.path().join("old");
    seed_actor_fixture(&old_home, "scope", 2);
    let old = MatterActor::open(&old_home).unwrap();
    let (inside, resume) = pause(&BEFORE_WRITER_CMD_HOOK);
    std::thread::scope(|s| {
        let write = s.spawn(|| write_heartbeat(&old, "r-0", 8111));
        inside.recv_timeout(LIMIT).unwrap();
        old.ro_pool.close_for_shutdown();
        let next = MatterActor::open(&old_home).unwrap();
        assert_eq!(write_heartbeat(&next, "r-1", 8112), Ok(8112));
        next.shutdown();
        drop(next);
        assert!(churn("after-exit", false).is_empty());
        resume.send(()).unwrap();
        assert_eq!(
            write.join().unwrap().unwrap_err().kind,
            ActorErrorKind::Fenced
        );
    });
    old.shutdown();
    assert_ne!(read_heartbeat_from_disk(&old_home, "r-0"), 8111);
    assert_eq!(read_heartbeat_from_disk(&old_home, "r-1"), 8112);
    let retained = churn("held", true);
    assert_eq!(retained.len(), 129);
    assert_eq!(write_heartbeat(&hero, "r-0", 8222), Ok(8222));
    assert_eq!(read_heartbeat_from_disk(&home, "r-0"), 8222);
    drop(retained);
    hero.shutdown();
}

#[test]
fn r5_accept_ce2_concurrent_same_path_reopen_old_gen_must_not_kill_new_gen_pool() {
    let home = tempfile::tempdir().unwrap();
    let (bot, _) = seed_actor_fixture(home.path(), "scope", 2);
    let old = MatterActor::open(home.path()).unwrap();
    let directory = DirectoryReader::open(home.path()).unwrap();
    let next = MatterActor::open(home.path()).unwrap();
    assert!(std::ptr::eq(&*old.ro_pool, &*next.ro_pool));
    let epoch = next.subscribe_auth_epoch();
    assert!(write_heartbeat(&old, "r-0", 9001).is_err());
    old.shutdown();
    assert_ne!(read_heartbeat_from_disk(home.path(), "r-0"), 9001);
    assert_eq!(old.snapshot().data_version, -1);
    assert_eq!(next.ro_pool.verify(), Ok(()));
    assert!(next.read_logical_for_bot("scope", &bot).unwrap().is_some());
    assert_eq!(write_heartbeat(&next, "r-1", 9002), Ok(9002));
    assert_eq!(read_heartbeat_from_disk(home.path(), "r-1"), 9002);
    assert!(next.snapshot().data_version >= 0);
    assert_eq!(*epoch.borrow(), 0);
    next.shutdown();
    assert!(
        directory.lookup(&[("scope", &bot)], false).unwrap()[0]
            .as_ref()
            .unwrap()
            .is_some()
    );
}

#[test]
fn r5_accept_ce3a_committed_loan_must_report_committed_unpublished_not_plain_fenced() {
    let home = tempfile::tempdir().unwrap();
    seed_actor_fixture(home.path(), "scope", 2);
    let old = MatterActor::open(home.path()).unwrap();
    let before = revision(&old);
    let (entered, inside) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    std::thread::scope(|s| {
        let actor = old.clone();
        let loan = s.spawn(move || actor.loan(|k| {
            k.db.execute_batch("BEGIN IMMEDIATE").unwrap();
            assert_eq!(k.db.execute("UPDATE matter_run_leases SET heartbeat_at_ms=7777, updated_at='7777' WHERE run_id='r-0'", []).unwrap(), 1);
            assert_eq!(k.db.execute(ADVANCE, []).unwrap(), 1);
            k.db.execute_batch("COMMIT").unwrap();
            entered.send(()).unwrap();
            wait.recv_timeout(LIMIT).unwrap();
        }));
        inside.recv_timeout(LIMIT).unwrap();
        assert_eq!(revision(&old), before + 1);
        old.ro_pool.close_for_shutdown();
        let next = MatterActor::open(home.path()).unwrap();
        let epoch = next.subscribe_auth_epoch();
        resume.send(()).unwrap();
        let error = loan.join().unwrap().unwrap_err();
        assert_eq!(error.kind, ActorErrorKind::Store);
        assert!(
            error.message.contains("committed_unpublished")
                && error.message.contains("matter_source_changed")
        );
        assert_eq!(next.current_seq(), 0);
        assert_eq!(write_heartbeat(&next, "r-1", 7778), Ok(7778));
        assert_eq!(*epoch.borrow(), 0);
        next.shutdown();
    });
    old.shutdown();
    assert_eq!(old.current_seq(), 0);
    assert_eq!(read_heartbeat_from_disk(home.path(), "r-0"), 7777);
    assert_eq!(read_heartbeat_from_disk(home.path(), "r-1"), 7778);
    let reopened = MatterActor::open(home.path()).unwrap();
    assert_eq!(revision(&reopened), before + 1);
    assert_eq!(reopened.stats().ops_committed, 0);
}

#[test]
fn r5_accept_ce3b_pre_commit_fenced_cause_and_unix_alias_subscribers() {
    let _lock = ACTOR_HOOK_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _hooks = ActorTestHookGuard;
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("old");
    seed_actor_fixture(&home, "scope", 2);
    let old = MatterActor::open(&home).unwrap();
    let epoch = old.subscribe_auth_epoch();
    #[cfg(unix)]
    let alias = {
        let path = tmp.path().join("alias");
        std::os::unix::fs::symlink(&home, &path).unwrap();
        // This alias cannot acquire a second pool while the incumbent
        // owns the physical file. A failed open cannot displace it.
        let conflict = MatterActor::open(&path).err().unwrap();
        assert_eq!(conflict.kind, ActorErrorKind::Fenced);
        assert_eq!(write_heartbeat(&old, "r-0", 7900), Ok(7900));
        path
    };
    #[cfg(not(unix))]
    let alias = home.clone();
    let (inside, resume) = pause(&BEFORE_WRITER_CMD_HOOK);
    let (closed, finish) = pause(&AFTER_SHUTDOWN_CLOSE_HOOK);
    let calls = Arc::new(AtomicUsize::new(0));
    std::thread::scope(|s| {
        let first = s.spawn(|| write_heartbeat(&old, "r-0", 7901));
        inside.recv_timeout(LIMIT).unwrap();
        let (borrow, loan) = mpsc::sync_channel(1);
        old.tx
            .send(ActorCmd::BorrowWriter { reply: borrow })
            .unwrap();
        let (shrink, maintenance) = mpsc::sync_channel(1);
        old.tx
            .send(ActorCmd::ShrinkMemory { reply: shrink })
            .unwrap();
        let (reply, last) = mpsc::sync_channel(1);
        let count = calls.clone();
        old.tx
            .send(ActorCmd::Write {
                durability: Durability::Transient,
                op: Box::new(move |_| {
                    count.fetch_add(1, Ordering::SeqCst);
                    Ok((Box::new(()), false))
                }),
                reply,
            })
            .unwrap();
        let shutdown = s.spawn(|| old.shutdown());
        closed.recv_timeout(LIMIT).unwrap();
        let next = MatterActor::open(&alias).unwrap();
        let next_epoch = next.subscribe_auth_epoch();
        assert_eq!(write_heartbeat(&next, "r-1", 7902), Ok(7902));
        finish.send(()).unwrap();
        resume.send(()).unwrap();
        shutdown.join().unwrap();
        for error in [
            first.join().unwrap().unwrap_err(),
            loan.recv_timeout(LIMIT).unwrap().err().unwrap(),
            maintenance.recv_timeout(LIMIT).unwrap().unwrap_err(),
            last.recv_timeout(LIMIT).unwrap().err().unwrap(),
        ] {
            assert_eq!(error.kind, ActorErrorKind::Fenced);
            assert!(
                error
                    .message
                    .contains("not_attempted: matter_source_changed")
            );
        }
        assert_eq!(*next_epoch.borrow(), 0);
        assert!(next.snapshot_checked().is_ok());
        next.shrink_writer().unwrap();
        next.shutdown();
    });
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(old.snapshot().data_version, -1);
    assert!(*epoch.borrow() >= 1);
    assert_ne!(read_heartbeat_from_disk(&home, "r-0"), 7901);
    assert_eq!(read_heartbeat_from_disk(&home, "r-1"), 7902);
}

#[test]
fn failed_successor_after_spawn_keeps_incumbent_and_its_readers() {
    let _lock = ACTOR_HOOK_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _hooks = ActorTestHookGuard;
    let home = tempfile::tempdir().unwrap();
    seed_actor_fixture(home.path(), "scope", 1);
    let live = MatterActor::open(home.path()).unwrap();
    let original = live.snapshot();
    *readers::BEFORE_READY.lock().unwrap() = Some((
        live.db_path().to_owned(),
        Box::new(|| Err(store_error("injected_startup_failure"))),
    ));
    let failure = MatterActor::open(home.path()).err().unwrap();
    assert_eq!(failure.message, "injected_startup_failure");
    assert!(Arc::ptr_eq(&original, &live.snapshot_checked().unwrap()));
    assert_eq!(write_heartbeat(&live, "r-0", 1003), Ok(1003));
    assert_eq!(read_heartbeat_from_disk(home.path(), "r-0"), 1003);
    let next = MatterActor::open(home.path()).unwrap();
    live.shutdown();
    assert!(next.snapshot_checked().is_ok());
}

#[test]
fn replacement_before_sql_commit_rolls_back_batch_and_vetoes_borrower() {
    for loan in [false, true] {
        let home = tempfile::tempdir().unwrap();
        seed_actor_fixture(home.path(), "scope", 1);
        let old = MatterActor::open(home.path()).unwrap();
        let before = revision(&old);
        let (entered, inside) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        std::thread::scope(|s| {
            let actor = old.clone();
            let t = s.spawn(move || {
                let op = move |db: &Connection| {
                    assert!(!db.is_autocommit());
                    assert_eq!(db.execute(ADVANCE, []).unwrap(), 1);
                    entered.send(()).unwrap();
                    wait.recv_timeout(LIMIT).unwrap();
                };
                if loan {
                    actor
                        .loan(|k| {
                            k.db.execute_batch("BEGIN IMMEDIATE").unwrap();
                            op(&k.db);
                            assert!(k.db.execute_batch("COMMIT").is_err());
                        })
                        .unwrap_err()
                } else {
                    actor
                        .write(Durability::Strong, move |db| {
                            op(db);
                            Ok(((), true))
                        })
                        .unwrap_err()
                }
            });
            inside.recv_timeout(LIMIT).unwrap();
            let next = MatterActor::open(home.path()).unwrap();
            assert_eq!(revision(&next), before);
            resume.send(()).unwrap();
            let error = t.join().unwrap();
            assert!(error.message.contains("matter_source_changed"));
            if loan {
                assert_eq!(error.kind, ActorErrorKind::Fenced);
            } else {
                assert!(error.message.contains("rolled_back"));
            }
            old.shutdown();
            assert_eq!(old.current_seq(), 0);
            assert_eq!(next.current_seq(), 0);
            assert_eq!(revision(&next), before);
            assert_eq!(write_heartbeat(&next, "r-0", 5001), Ok(5001));
        });
    }
}

#[test]
fn guarded_commit_precedes_activation_and_lost_publication_never_replays() {
    let _lock = ACTOR_HOOK_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _hooks = ActorTestHookGuard;
    let home = tempfile::tempdir().unwrap();
    seed_actor_fixture(home.path(), "scope", 1);
    let old = MatterActor::open(home.path()).unwrap();
    let before = revision(&old);
    let (queued, drain) = pause(&BEFORE_WRITER_CMD_HOOK);
    let (committing, commit) = pause(&COMMIT_GUARDED_HOOK);
    let (publishing, publish) = pause(&BEFORE_PUBLISH_HOOK);
    let (waiting, blocked) = mpsc::channel();
    *readers::WAITING_FOR_WRITER.lock().unwrap() = Some(waiting);
    std::thread::scope(|s| {
        let write = s.spawn(|| {
            old.write(Durability::Strong, |db| {
                assert_eq!(db.execute(ADVANCE, []).unwrap(), 1);
                assert_eq!(
                    db.execute(
                        "UPDATE matters SET changed_at=7001 WHERE matter_id='m-0'",
                        []
                    )
                    .unwrap(),
                    1
                );
                Ok(((), true))
            })
        });
        queued.recv_timeout(LIMIT).unwrap();
        let (reply, sibling) = mpsc::sync_channel(1);
        old.tx
            .send(ActorCmd::Write {
                durability: Durability::Transient,
                op: Box::new(|db| {
                    assert_eq!(db.execute(ADVANCE, []).unwrap(), 1);
                    Err(store_error("local_savepoint_failure"))
                }),
                reply,
            })
            .unwrap();
        drain.send(()).unwrap();
        committing.recv_timeout(LIMIT).unwrap();
        let open = s.spawn(|| MatterActor::open(home.path()));
        blocked.recv_timeout(LIMIT).unwrap();
        assert_eq!(revision(&old), before);
        commit.send(()).unwrap();
        publishing.recv_timeout(LIMIT).unwrap();
        let next = open.join().unwrap().unwrap();
        assert_eq!(next.snapshot().matters["m-0"].changed_at, 7001);
        assert_eq!(revision(&next), before + 1);
        publish.send(()).unwrap();
        let error = write.join().unwrap().unwrap_err();
        assert!(error.message.contains("committed_unpublished"));
        let local = sibling.recv_timeout(LIMIT).unwrap().err().unwrap();
        assert_eq!(local.message, "local_savepoint_failure");
        assert_eq!(old.current_seq(), 0);
        assert_eq!(old.stats().ops_committed, 1);
        assert_eq!(next.current_seq(), 0);
        assert_eq!(next.snapshot().auth_epoch, 0);
        assert!(next.snapshot_checked().is_ok());
        next.shutdown();
    });
    old.shutdown();
    let reopened = MatterActor::open(home.path()).unwrap();
    assert_eq!(revision(&reopened), before + 1);
    assert_eq!(
        reopened.snapshot_checked().unwrap().matters["m-0"].changed_at,
        7001
    );
}

#[test]
fn unknown_batch_does_not_execute_pending_loan_or_tail() {
    let _lock = ACTOR_HOOK_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _hooks = ActorTestHookGuard;
    let home = tempfile::tempdir().unwrap();
    seed_actor_fixture(home.path(), "scope", 1);
    let actor = MatterActor::open(home.path()).unwrap();
    let before = revision(&actor);
    let (inside, resume) = pause(&BEFORE_WRITER_CMD_HOOK);
    std::thread::scope(|s| {
        let first = s.spawn(|| {
            actor.write(Durability::Strong, |db| {
                db.execute(ADVANCE, []).unwrap();
                db.rollback_hook(None::<fn()>);
                Err::<((), bool), _>(store_error("lost_rollback_proof"))
            })
        });
        inside.recv_timeout(LIMIT).unwrap();
        let (reply, loan) = mpsc::sync_channel(1);
        actor.tx.send(ActorCmd::BorrowWriter { reply }).unwrap();
        let (reply, tail) = mpsc::sync_channel(1);
        actor.tx.send(ActorCmd::ShrinkMemory { reply }).unwrap();
        resume.send(()).unwrap();
        let error = first.join().unwrap().unwrap_err();
        assert!(
            error.message.contains("effect_unknown")
                && error.message.contains("lost_rollback_proof")
        );
        for error in [
            loan.recv_timeout(LIMIT).unwrap().err().unwrap(),
            tail.recv_timeout(LIMIT).unwrap().unwrap_err(),
        ] {
            assert!(error.message.starts_with("not_attempted"));
        }
    });
    actor.shutdown();
    assert_eq!(actor.current_seq(), 0);
    assert_eq!(revision(&actor), before);
    let next = MatterActor::open(home.path()).unwrap();
    assert_eq!(write_heartbeat(&next, "r-0", 6001), Ok(6001));
    assert_eq!(revision(&next), before);
}

#[test]
fn independent_and_maintenance_commits_require_fresh_reads_without_actor_publication() {
    use crate::matter::v10::MaintenanceWriter;
    let home = tempfile::tempdir().unwrap();
    seed_actor_fixture(home.path(), "scope", 1);
    let actor = MatterActor::open(home.path()).unwrap();
    let before = actor.snapshot();
    let mut independent = MatterKernelV10::open_live(home.path()).unwrap();
    let bot = uuid::Uuid::new_v4().to_string();
    let logical = independent.register_bot("scope", &bot).unwrap();
    drop(independent);
    assert_eq!(
        actor.read_logical_for_bot("scope", &bot).unwrap(),
        Some(logical.clone())
    );
    assert!(actor.snapshot_checked().is_err());
    let mut maintenance = MaintenanceWriter::open_live(home.path()).unwrap();
    maintenance
        .update_matter_view_meta("m-0", 0, "original", 1)
        .unwrap();
    assert!(
        maintenance
            .update_matter_view_meta("m-0", 9, "stale", 2)
            .is_err()
    );
    drop(maintenance);
    actor.shrink_writer().unwrap();
    assert!(Arc::ptr_eq(&before, &actor.snapshot()));
    actor.shutdown();
    let next = MatterActor::open(home.path()).unwrap();
    assert_eq!(
        next.snapshot().roster.get(&("scope".into(), bot)),
        Some(&logical)
    );
    let receipt: (String, i64, i64) = cold(&next)
        .query_row(
            "SELECT title,read_cursor,revision FROM matter_view_meta WHERE matter_id='m-0'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(receipt, ("original".into(), 1, 1));
    assert_eq!(next.current_seq(), 0);
}

#[test]
fn unwind_before_command_settles_the_entire_unstarted_queue() {
    let _lock = ACTOR_HOOK_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _hooks = ActorTestHookGuard;
    let home = tempfile::tempdir().unwrap();
    seed_actor_fixture(home.path(), "scope", 1);
    let actor = MatterActor::open(home.path()).unwrap();
    let (enter, inside) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    *BEFORE_WRITER_CMD_HOOK.lock().unwrap() = Some(Box::new(move || {
        enter.send(()).unwrap();
        wait.recv_timeout(LIMIT).unwrap();
        panic!("injected_writer_unwind_before_command");
    }));
    std::thread::scope(|s| {
        let write = s.spawn(|| write_heartbeat(&actor, "r-0", 7123));
        inside.recv_timeout(LIMIT).unwrap();
        let (reply, loan) = mpsc::sync_channel(1);
        actor.tx.send(ActorCmd::BorrowWriter { reply }).unwrap();
        let (reply, tail) = mpsc::sync_channel(1);
        actor.tx.send(ActorCmd::ShrinkMemory { reply }).unwrap();
        resume.send(()).unwrap();
        for error in [
            write.join().unwrap().unwrap_err(),
            loan.recv_timeout(LIMIT).unwrap().err().unwrap(),
            tail.recv_timeout(LIMIT).unwrap().unwrap_err(),
        ] {
            assert_eq!(error.message, "not_attempted: writer_panicked");
        }
    });
    let writer = actor.thread.lock().unwrap().take().unwrap();
    let panic = writer.join().unwrap_err();
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"injected_writer_unwind_before_command")
    );
    assert_eq!(actor.snapshot().data_version, -1);
    assert_ne!(read_heartbeat_from_disk(home.path(), "r-0"), 7123);
    let next = MatterActor::open(home.path()).unwrap();
    assert_eq!(write_heartbeat(&next, "r-0", 7124), Ok(7124));
}

#[test]
fn committed_loan_restore_failure_keeps_original_receipt_and_seals_writer() {
    let home = tempfile::tempdir().unwrap();
    seed_actor_fixture(home.path(), "scope", 1);
    let actor = MatterActor::open(home.path()).unwrap();
    let before = revision(&actor);
    let error = actor
        .loan(|k| {
            k.db.execute_batch("BEGIN IMMEDIATE").unwrap();
            assert_eq!(k.db.execute(ADVANCE, []).unwrap(), 1);
            k.db.execute_batch("COMMIT").unwrap();
            k.db.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_SQL_LENGTH, 5)
                .unwrap();
        })
        .unwrap_err();
    assert!(
        error
            .message
            .starts_with("committed_unpublished: writer_restore_failed")
    );
    assert!(!error.is_transient_lock());
    assert_eq!(actor.current_seq(), 0);
    assert_eq!(actor.snapshot().data_version, -1);
    assert!(actor.loan(|_| panic!("sealed loan cannot run")).is_err());
    actor.shutdown();
    let next = MatterActor::open(home.path()).unwrap();
    assert_eq!(revision(&next), before + 1);
    assert_eq!(write_heartbeat(&next, "r-0", 7145), Ok(7145));
    assert_eq!(revision(&next), before + 1);
}

#[test]
fn precommit_waits_for_startup_while_evict_joins_without_blocking_other_roots() {
    let _lock = ACTOR_HOOK_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _hooks = ActorTestHookGuard;
    for expire in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        seed_actor_fixture(home.path(), "scope", 1);
        seed_actor_fixture(other.path(), "scope", 1);
        let old = actor_for(home.path()).unwrap();
        let before = revision(&old);
        let canonical = home.path().canonicalize().unwrap();
        let gate = actor_gate(&canonical);
        let (held, transaction) = mpsc::channel();
        let (commit, go) = mpsc::channel();
        let (ready, preparing) = mpsc::channel();
        let (activate, start) = mpsc::channel();
        *readers::BEFORE_READY.lock().unwrap() = Some((
            old.db_path().to_owned(),
            Box::new(move || {
                ready.send(()).unwrap();
                start.recv_timeout(LIMIT).unwrap();
                Ok(())
            }),
        ));
        let (waiting, blocked) = mpsc::channel();
        *readers::WAITING_FOR_WRITER.lock().unwrap() = Some(waiting);
        let (closed, join) = pause(&AFTER_SHUTDOWN_CLOSE_HOOK);
        std::thread::scope(|s| {
            let actor = old.clone();
            let loan = s.spawn(move || {
                actor.loan(|k| {
                    k.db.execute_batch("BEGIN IMMEDIATE").unwrap();
                    assert_eq!(k.db.execute(ADVANCE, []).unwrap(), 1);
                    held.send(()).unwrap();
                    go.recv_timeout(LIMIT).unwrap();
                    let _limit = expire.then(|| {
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(1))
                    });
                    assert!(k.db.execute_batch("COMMIT").is_err());
                    assert!(k.db.is_autocommit());
                })
            });
            transaction.recv_timeout(LIMIT).unwrap();
            let open = s.spawn(|| MatterActor::open(&canonical));
            preparing.recv_timeout(LIMIT).unwrap();
            commit.send(()).unwrap();
            blocked.recv_timeout(LIMIT).unwrap();
            let exit = s.spawn(|| evict_actor(home.path()));
            closed.recv_timeout(LIMIT).unwrap();
            assert!(gate.try_lock().is_err());
            join.send(()).unwrap();
            assert_eq!(revision(&old), before);
            let independent = MatterActor::open(other.path()).unwrap();
            assert_eq!(write_heartbeat(&independent, "r-0", 8891), Ok(8891));
            if !expire {
                activate.send(()).unwrap();
            }
            let error = loan.join().unwrap().unwrap_err();
            if expire {
                assert_eq!(error.kind, ActorErrorKind::Busy);
                activate.send(()).unwrap();
            } else {
                assert_eq!(error.kind, ActorErrorKind::Fenced);
            }
            let next = open.join().unwrap().unwrap();
            exit.join().unwrap();
            assert!(gate.try_lock().is_ok());
            assert_eq!(revision(&next), before);
            assert_eq!(write_heartbeat(&next, "r-0", 8892), Ok(8892));
            assert_eq!(read_heartbeat_from_disk(other.path(), "r-0"), 8891);
        });
    }
}

#[test]
fn zero_frame_seal_and_lost_return_bound_reopen_without_guessing_a_commit() {
    let _lock = ACTOR_HOOK_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _hooks = ActorTestHookGuard;
    for lose in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        seed_actor_fixture(home.path(), "scope", 1);
        seed_actor_fixture(other.path(), "scope", 1);
        let old = actor_for(home.path()).unwrap();
        let canonical = home.path().canonicalize().unwrap();
        let gate = actor_gate(&canonical);
        let before = revision(&old);
        let (entered, inside) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let (waiting, blocked) = mpsc::channel();
        *readers::WAITING_FOR_WRITER.lock().unwrap() = Some(waiting);
        let (closed, join) = pause(&AFTER_SHUTDOWN_CLOSE_HOOK);
        std::thread::scope(|s| {
            let actor = old.clone();
            let loan = s.spawn(move || {
                actor.loan(|k| {
                    k.db.execute_batch("BEGIN IMMEDIATE; COMMIT").unwrap();
                    assert!(k.db.is_autocommit());
                    entered.send(()).unwrap();
                    wait.recv_timeout(LIMIT).unwrap();
                    lease::LOSE_RETURN.set(lose);
                })
            });
            inside.recv_timeout(LIMIT).unwrap();
            let exit = s.spawn(|| evict_actor(home.path()));
            closed.recv_timeout(LIMIT).unwrap();
            assert!(gate.try_lock().is_err());
            join.send(()).unwrap();
            let open = s.spawn(|| {
                let _limit = (!lose)
                    .then(|| crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(1)));
                MatterActor::open(&canonical)
            });
            blocked.recv_timeout(LIMIT).unwrap();
            assert!(!exit.is_finished());
            let independent = MatterActor::open(other.path()).unwrap();
            assert_eq!(write_heartbeat(&independent, "r-0", 8893), Ok(8893));
            let next = if lose {
                resume.send(()).unwrap();
                let error = loan.join().unwrap().unwrap_err();
                assert_eq!(error.message, "effect_unknown: writer_return_unknown");
                open.join().unwrap().unwrap()
            } else {
                assert_eq!(
                    open.join().unwrap().err().unwrap().kind,
                    ActorErrorKind::Busy
                );
                resume.send(()).unwrap();
                assert_eq!(loan.join().unwrap().unwrap(), ((), false));
                exit.join().unwrap();
                let next = actor_for(home.path()).unwrap();
                assert_eq!(revision(&next), before);
                assert_eq!(write_heartbeat(&next, "r-0", 8894), Ok(8894));
                evict_actor(home.path());
                return;
            };
            exit.join().unwrap();
            assert!(gate.try_lock().is_ok());
            assert_eq!(next.current_seq(), 0);
            assert_eq!(revision(&next), before);
            assert_eq!(write_heartbeat(&next, "r-0", 8894), Ok(8894));
        });
        assert_eq!(old.current_seq(), 0);
        assert!(write_heartbeat(&old, "r-0", 8895).is_err());
        assert_eq!(read_heartbeat_from_disk(home.path(), "r-0"), 8894);
        assert_eq!(read_heartbeat_from_disk(other.path(), "r-0"), 8893);
    }
}

#[test]
fn borrower_sealing_own_queue_does_not_join_its_waiting_writer() {
    let home = tempfile::tempdir().unwrap();
    seed_actor_fixture(home.path(), "scope", 1);
    let actor = MatterActor::open(home.path()).unwrap();
    let before = revision(&actor);
    let receipt = actor
        .loan(|k| {
            k.db.execute_batch("BEGIN IMMEDIATE").unwrap();
            assert_eq!(k.db.execute(ADVANCE, []).unwrap(), 1);
            actor.shutdown();
            assert_eq!(
                actor_for(home.path()).err().unwrap().message,
                "nested_actor_write"
            );
            k.db.execute_batch("COMMIT").unwrap();
        })
        .unwrap();
    assert_eq!(receipt, ((), true));
    assert_eq!(actor.current_seq(), 1);
    let next = MatterActor::open(home.path()).unwrap();
    assert_eq!(revision(&next), before + 1);
    assert_eq!(next.current_seq(), 0);
}

#[test]
fn registration_change_is_visible_on_held_directory_and_reopened_actor() {
    use crate::{PolicyStore, StoreError};
    use serde_json::json;
    use std::fs;
    let root = tempfile::tempdir().unwrap();
    let home = root.path().canonicalize().unwrap();
    let (bot, _) = seed_actor_fixture(&home, "scope", 0);
    let next = uuid::Uuid::new_v4().to_string();
    fs::create_dir_all(home.join("projects/scope")).unwrap();
    fs::write(home.join("projects/scope/profile.json"),json!({"workspaceId":"scope","registrationId":bot,"agentConversationId":"locator","displayName":"fixture","avatar":{}}).to_string()).unwrap();
    fs::write(
        home.join("projects/registry.json"),
        json!({"projects":[{"workspaceId":"scope","path":home,"realPath":home}]}).to_string(),
    )
    .unwrap();
    let actor = MatterActor::open(&home).unwrap();
    let directory = DirectoryReader::open(&home).unwrap();
    let policy = PolicyStore::new(&home);
    let logical = actor.read_logical_for_bot("scope", &bot).unwrap().unwrap();
    let epoch = actor.subscribe_auth_epoch();
    let before = revision(&actor);
    let lookup = |id: &str| {
        directory
            .lookup(&[("scope", id)], false)
            .unwrap()
            .pop()
            .unwrap()
            .unwrap()
            .map(|row| row.0)
    };
    let metadata = || policy.registered_bot_metadata("scope", "locator");
    assert_eq!(lookup(&bot).as_ref(), Some(&logical));
    assert!(metadata().unwrap().unwrap()["id"] == logical);
    let change = |rollback: bool| {
        let from = bot.clone();
        let to = next.clone();
        actor.write(Durability::Strong,move |db|{
            assert!(!db.is_autocommit());
            assert_eq!(db.execute("UPDATE logical_conversations SET bot_id=?1 WHERE workspace_id='scope' AND bot_id=?2",params![to,from]).unwrap(),1);
            assert_eq!(db.execute(ADVANCE,[]).unwrap(),1);
            if rollback {return Err(store_error("test_veto"));}
            Ok(((),true))
        })
    };
    assert_eq!(change(true).unwrap_err().message, "test_veto");
    assert_eq!(revision(&actor), before);
    assert_eq!(*epoch.borrow(), 0);
    assert!(metadata().unwrap().unwrap()["id"] == logical);
    assert_eq!(lookup(&bot).as_ref(), Some(&logical));
    change(false).unwrap();
    assert_eq!(revision(&actor), before + 1);
    assert_eq!(*epoch.borrow(), 1);
    assert_eq!(lookup(&bot), None);
    assert_eq!(lookup(&next).as_ref(), Some(&logical));
    assert_eq!(metadata(), Err(StoreError::OutOfScope));
    assert_eq!(actor.read_logical_for_bot("scope", &bot).unwrap(), None);
    let snap = actor.snapshot_checked().unwrap();
    assert!(!snap.roster.contains_key(&("scope".into(), bot.clone())));
    assert_eq!(
        snap.roster.get(&("scope".into(), next.clone())),
        Some(&logical)
    );
    drop(directory);
    actor.shutdown();
    drop(actor);
    let reopened = MatterActor::open(&home).unwrap();
    assert_eq!(reopened.read_logical_for_bot("scope", &bot).unwrap(), None);
    assert_eq!(
        reopened.read_logical_for_bot("scope", &next).unwrap(),
        Some(logical)
    );
    assert_eq!(
        PolicyStore::new(&home).registered_bot_metadata("scope", "locator"),
        Err(StoreError::OutOfScope)
    );
    assert_eq!(revision(&reopened), before + 1);
    assert_eq!(reopened.current_seq(), 0);
    eprintln!(
        "rollback kept old registration and epoch, commit advanced once, held and reopened old registration denied, successor mapped, no rewrite"
    );
}
