use super::*;
use crate::matter::{v10::Fence, v11::*};
use std::sync::atomic::AtomicUsize;

type Receipt = mpsc::Receiver<Result<AnyReply, ActorError>>;

// Queue behind the borrowed writer, without depending on timing or scheduler fairness.
fn queue(
    actor: &MatterActor,
    durability: Durability,
    f: impl FnOnce(&Connection) -> Result<bool, ActorError> + Send + 'static,
) -> Receipt {
    let (reply, rx) = mpsc::sync_channel(1);
    let op: WriteBox = Box::new(move |db| {
        let auth_changed = f(db)?;
        Ok((Box::new(()), auth_changed))
    });
    actor
        .tx
        .send(ActorCmd::Write {
            durability,
            op,
            reply,
        })
        .unwrap();
    rx
}

fn reopen(actor: &MatterActor) -> Connection {
    let db =
        Connection::open_with_flags(actor.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    db
}

#[test]
fn rollback_stops_batch_but_abort_is_local() {
    for tier in [Durability::Strong, Durability::Transient] {
        for (size, bad) in [(2, 0), (1, 0), (2, 1), (16, 0), (16, 7), (16, 15)] {
            for lost in [true, false] {
                let dir = tempfile::tempdir().unwrap();
                let actor = MatterActor::open(dir.path()).unwrap();
                actor
                    .write(tier, |db| {
                        db.execute_batch("CREATE TABLE specimen(x INTEGER PRIMARY KEY)")
                            .unwrap();
                        Ok(((), true))
                    })
                    .unwrap();
                let before = actor.snapshot();
                let calls = Arc::new(AtomicUsize::new(0));
                let receipts = actor
                    .with_writer(None, |_| {
                        let mut receipts = Vec::new();
                        for i in 0..size {
                            let counter = calls.clone();
                            receipts.push(queue(&actor, tier, move |db| {
                                counter.fetch_add(1, Ordering::Relaxed);
                                db.execute("INSERT INTO specimen VALUES(?)", [i]).unwrap();
                                if i == bad {
                                    let sql = if lost {
                                        "INSERT OR ROLLBACK INTO specimen VALUES(?)"
                                    } else {
                                        "INSERT OR ABORT INTO specimen VALUES(?)"
                                    };
                                    db.execute(sql, [i]).map_err(ActorError::from_sql)?;
                                }
                                Ok(true)
                            }));
                        }
                        Ok((receipts, false))
                    })
                    .unwrap();
                let replies: Vec<_> = receipts
                    .into_iter()
                    .map(|r| r.recv().unwrap().map(|_| ()))
                    .collect();
                let rows = reopen(&actor)
                    .prepare("SELECT x FROM specimen ORDER BY x")
                    .unwrap()
                    .query_map([], |r| r.get::<_, usize>(0))
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap();
                let count = calls.load(Ordering::Relaxed);
                eprintln!(
                    "{tier:?} size={size} bad={bad} lost={lost} calls={count} rows={rows:?} replies={replies:?}"
                );
                assert_eq!(count, if lost { bad + 1 } else { size });
                assert_eq!(
                    rows,
                    (0..size).filter(|&i| !lost && i != bad).collect::<Vec<_>>()
                );
                for (i, reply) in replies.iter().enumerate() {
                    assert_eq!(reply.is_ok(), !lost && i != bad);
                    if i == bad {
                        assert!(reply.as_ref().unwrap_err().message.contains("UNIQUE"));
                    }
                    if lost && i > bad {
                        assert!(
                            reply
                                .as_ref()
                                .unwrap_err()
                                .message
                                .contains("not_attempted")
                        );
                    }
                }
                let advance = u64::from(!rows.is_empty());
                assert_eq!(actor.current_seq(), before.seq + advance);
                assert_eq!(actor.snapshot().seq, before.seq + advance);
                assert_eq!(actor.snapshot().auth_epoch, before.auth_epoch + advance);
                assert_eq!(
                    *actor.subscribe_auth_epoch().borrow(),
                    before.auth_epoch + advance
                );
                actor
                    .write(tier, |db| {
                        db.execute("INSERT INTO specimen VALUES(99)", []).unwrap();
                        Ok(((), false))
                    })
                    .unwrap();
                assert_eq!(actor.current_seq(), before.seq + advance + 1);
                actor.shutdown();
                assert_eq!(
                    reopen(&actor)
                        .query_row("SELECT count(*) FROM specimen WHERE x=99", [], |r| r
                            .get::<_, i64>(0))
                        .unwrap(),
                    1
                );
            }
        }
    }
}

fn seed(
    actor: &MatterActor,
    scope: &str,
    logical: &str,
    delivery: &str,
    body: String,
) -> EnqueueDeliveryCmd {
    let kind = DeliveryTargetKind::MainChat;
    actor
        .set_slot_phase(
            scope.into(),
            kind,
            logical.into(),
            ExecutionSlotPhase::Preparing,
            Some(
                if scope == "ws-two" {
                    "turn-2"
                } else {
                    "turn-1"
                }
                .into(),
            ),
            Some(false),
            None,
            None,
            Some("epoch-1".into()),
            DeliveryEngineKind::Acp,
            false,
            1010,
        )
        .unwrap();
    let cmd = EnqueueDeliveryCmd {
        delivery_id: delivery.into(),
        scope: scope.into(),
        target_kind: kind,
        target_id: logical.into(),
        matter_id: None,
        run_id: None,
        session_id: Some(logical.into()),
        sender_kind: DeliverySenderKind::User,
        sender_ref: "owner:desktop".into(),
        intent: DeliveryIntent::Followup,
        body_text: body,
        attachments_json: "[]".into(),
        engine_kind: DeliveryEngineKind::Acp,
        supports_mid_turn_steer: false,
        ack_unknown_risk: false,
        interrupt_requested: false,
        write_mode: false,
        claim_owner: "main_chat:epoch-1".into(),
        claim_ttl_ms: 120000,
        now_ms: 1020,
    };
    actor.admit_main_chat_delivery(cmd.clone(), true).unwrap();
    cmd
}

fn action(cmd: &EnqueueDeliveryCmd, withdraw: bool) -> QueueActionCmd {
    let delivery_id = cmd.delivery_id.clone();
    QueueActionCmd {
        scope: cmd.scope.clone(),
        target_kind: cmd.target_kind,
        target_id: cmd.target_id.clone(),
        claim_owner: "supervisor:1".into(),
        claim_ttl_ms: 120000,
        now_ms: 1021,
        action: if withdraw {
            QueueActionKind::WithdrawToEdit {
                delivery_id,
                expected_version: 1,
            }
        } else {
            QueueActionKind::Cancel {
                delivery_id,
                expected_version: 1,
            }
        },
    }
}

#[test]
fn cancel_page_limit_never_commits_sibling_workspace() {
    for op in ["admit", "withdraw", "cancel"] {
        for (full, reverse) in [(true, false), (true, true), (false, false), (false, true)] {
            let dir = tempfile::tempdir().unwrap();
            let mut kernel = MatterKernelV10::open_live(dir.path()).unwrap();
            let mut init = |workspace, bot: &str| {
                kernel
                    .initialize_workspace(
                        Fence {
                            workspace,
                            owner: "test-host",
                            generation: 1,
                            now: 1000,
                        },
                        60000,
                        bot,
                    )
                    .unwrap()
            };
            let first = init("ws-r46", "bot-r46");
            let second = init("ws-two", "bot-two");
            drop(kernel);
            let actor = MatterActor::open(dir.path()).unwrap();
            // This row fits one page until the status grows from queued to cancelled.
            let a = seed(&actor, "ws-r46", &first, "seed", "x".repeat(3854));
            let b = seed(&actor, "ws-two", &second, "second", "tiny".into());
            let before = actor.current_seq();
            let calls = Arc::new(AtomicUsize::new(0));
            let receipts = actor
                .with_writer(None, |db| {
                    if full {
                        db.execute_batch("PRAGMA max_page_count=1").unwrap();
                    }
                    let mut r = Vec::new();
                    for is_a in [!reverse, reverse] {
                        let counter = calls.clone();
                        let cmd = if is_a { a.clone() } else { b.clone() };
                        r.push(queue(&actor, Durability::Strong, move |db| {
                            if !is_a {
                                counter.fetch_add(1, Ordering::Relaxed);
                            }
                            if !is_a && op == "admit" {
                                let mut third = cmd;
                                third.delivery_id = "third".into();
                                third.now_ms = 1022;
                                admit_main_chat_delivery(db, &third, true)
                                    .map_err(ActorError::from_kernel)?;
                            } else {
                                apply_queue_action(db, &action(&cmd, !is_a && op == "withdraw"))
                                    .map_err(ActorError::from_kernel)?;
                            }
                            Ok(false)
                        }));
                    }
                    Ok((r, false))
                })
                .unwrap();
            let replies: Vec<_> = receipts
                .into_iter()
                .map(|r| r.recv().unwrap().map(|_| ()))
                .collect();
            let s = actor
                .read_projected_slot_snapshot("ws-two", DeliveryTargetKind::MainChat, &second)
                .unwrap();
            let db = reopen(&actor);
            let rows=db.prepare("SELECT delivery_id,seq,delivery_status,version FROM worker_deliveries ORDER BY scope,seq").unwrap().query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?))).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
            eprintln!(
                "{op} full={full} reverse={reverse} replies={replies:?} rows={rows:?} B_calls={}",
                calls.load(Ordering::Relaxed)
            );
            assert_eq!(calls.load(Ordering::Relaxed), usize::from(!full || reverse));
            assert!(replies.iter().all(|r| r.is_err() == full));
            if full {
                assert!(
                    replies[usize::from(reverse)]
                        .as_ref()
                        .unwrap_err()
                        .message
                        .contains("full")
                );
            }
            assert_eq!(actor.current_seq(), before + u64::from(!full));
            assert_eq!(actor.snapshot().seq, actor.current_seq());
            assert_eq!(s.slot.state_revision, if full { 2 } else { 3 });
            assert_eq!(
                s.head.unwrap().next_seq,
                if !full && op == "admit" { 3 } else { 2 }
            );
            assert_eq!(rows.len(), if !full && op == "admit" { 3 } else { 2 });
            for (i, (id, seq, status, version)) in rows.iter().enumerate() {
                let changed = !full && (i == 0 || (i == 1 && op != "admit"));
                assert_eq!(id, ["seed", "second", "third"][i]);
                assert_eq!(*seq, if i == 2 { 2 } else { 1 });
                assert_eq!(*version, if changed { 2 } else { 1 });
                assert_eq!(status, if changed { "cancelled" } else { "queued" });
            }
            if full {
                actor.apply_queue_action(action(&b, false)).unwrap();
            }
            actor.shutdown();
        }
    }
}

#[test]
fn control_failures_stop_at_the_fault_and_preserve_the_cause() {
    use rusqlite::limits::Limit::SQLITE_LIMIT_SQL_LENGTH;
    for stage in [
        "begin",
        "savepoint",
        "rollback_to",
        "release",
        "commit",
        "rollback",
        "replace",
        "panic",
        "lost_hook",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (db, _guard, _source) =
            open_writer_conn(dir.path(), &dir.path().join(crate::matter::MATTER_DATABASE)).unwrap();
        db.execute_batch("CREATE TABLE parent(x PRIMARY KEY); CREATE TABLE child(y REFERENCES parent(x) DEFERRABLE INITIALLY DEFERRED);").unwrap();
        let publisher = Publisher {
            readers: RoPool::existing(dir.path()).unwrap(),
            snapshot: Arc::new(SnapshotSlot::new(
                load_snapshot_from_conn(&db, 0, 0).unwrap(),
            )),
            auth_epoch_tx: watch::channel(0).0,
            stats: Default::default(),
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let (tail, rest) = mpsc::sync_channel(1);
        let calls = Arc::new(AtomicUsize::new(0));
        let first = calls.clone();
        let second = calls.clone();
        let mut writes: Vec<(WriteBox, ReplyTx)> = vec![
            (
                Box::new(move |db| {
                    first.fetch_add(1, Ordering::Relaxed);
                    db.execute_batch("INSERT INTO child VALUES(1)").unwrap();
                    match stage {
                        "rollback_to" | "rollback" => {
                            db.set_limit(
                                SQLITE_LIMIT_SQL_LENGTH,
                                if stage == "rollback" { 5 } else { 19 },
                            )
                            .unwrap();
                            return Err(store_error("first_cause"));
                        }
                        "release" => {
                            db.set_limit(SQLITE_LIMIT_SQL_LENGTH, 12).unwrap();
                        }
                        "replace" => assert!(db.execute_batch("COMMIT; BEGIN IMMEDIATE").is_err()),
                        "lost_hook" => db.rollback_hook(None::<fn()>),
                        "panic" => panic!("intentional unwind"),
                        _ => (),
                    }
                    Ok((Box::new(()), true))
                }),
                tx,
            ),
            (
                Box::new(move |_| {
                    second.fetch_add(1, Ordering::Relaxed);
                    Ok((Box::new(()), false))
                }),
                tail,
            ),
        ];
        let limit = db
            .set_limit(
                SQLITE_LIMIT_SQL_LENGTH,
                match stage {
                    "begin" => 10,
                    "savepoint" => 17,
                    _ => 1_000_000,
                },
            )
            .unwrap();
        let reusable = batch::execute(&db, &mut writes, &publisher);
        db.set_limit(SQLITE_LIMIT_SQL_LENGTH, limit).unwrap();
        let a = rx.recv().unwrap().unwrap_err();
        let b = rest.recv().unwrap().unwrap_err();
        let count = calls.load(Ordering::Relaxed);
        eprintln!("stage={stage} calls={count} reusable={reusable} replies={a:?} {b:?}");
        assert_eq!(
            count,
            match stage {
                "begin" | "savepoint" => 0,
                "commit" => 2,
                _ => 1,
            }
        );
        assert_eq!(reusable, !matches!(stage, "rollback" | "lost_hook"));
        if stage != "commit" {
            assert!(b.message.contains("not_attempted"));
        }
        if stage.starts_with("rollback") {
            assert!(a.message.contains("first_cause"));
        }
        if reusable {
            assert!(db.is_autocommit());
        } else {
            assert!(a.message.contains("effect_unknown"));
        }
        assert_eq!(publisher.snapshot.load().seq, 0);
        drop(db);
        let check = Connection::open_with_flags(
            dir.path().join(crate::matter::MATTER_DATABASE),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_eq!(
            check
                .query_row("SELECT count(*) FROM child", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn mixed_tiers_preserve_order_and_do_not_restart_after_rollback() {
    for first in [Durability::Strong, Durability::Transient] {
        let dir = tempfile::tempdir().unwrap();
        let actor = MatterActor::open(dir.path()).unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        let (a,b)=actor.with_writer(None,|_|{
            let a=queue(&actor,first,|db|{
                assert_eq!(db.query_row("PRAGMA synchronous",[],|r|r.get::<_,i64>(0)).unwrap(),2);
                db.execute_batch("CREATE TABLE rollback_test(x UNIQUE);INSERT INTO rollback_test VALUES(1);INSERT OR ROLLBACK INTO rollback_test VALUES(1)").map_err(ActorError::from_sql)?;
                Ok(true)
            });
            let b=queue(&actor,if first==Durability::Strong{Durability::Transient}else{Durability::Strong},move|_|{
                c.fetch_add(1,Ordering::Relaxed);
                Ok(true)
            });
            Ok(((a,b),false))
        }).unwrap();
        assert!(a.recv().unwrap().unwrap_err().message.contains("UNIQUE"));
        assert!(
            b.recv()
                .unwrap()
                .unwrap_err()
                .message
                .contains("not_attempted")
        );
        assert_eq!(count.load(Ordering::Relaxed), 0);
        assert_eq!(actor.current_seq(), 0);
    }
}

#[test]
fn borrowed_commit_publishes_even_on_error_and_read_or_rollback_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let actor = MatterActor::open(dir.path()).unwrap();
    let mut epoch = actor.subscribe_auth_epoch();
    let err = actor.with_kernel(false, |k| -> crate::matter::v10::Result<()> {
        k.initialize_workspace(
            Fence {
                workspace: "w",
                owner: "host",
                generation: 1,
                now: 1000,
            },
            60000,
            "b",
        )?;
        Err(Error::Conflict)
    });
    assert!(matches!(err, Err(Error::Conflict)));
    let snapshot = actor.snapshot();
    let logical:String=reopen(&actor).query_row("SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id='w' AND bot_id='b'",[],|r|r.get(0)).unwrap();
    assert_eq!(
        snapshot.roster.get(&("w".into(), "b".into())),
        Some(&logical)
    );
    assert_eq!((snapshot.seq, snapshot.auth_epoch), (1, 1));
    assert_eq!(*epoch.borrow_and_update(), 1);
    actor
        .with_writer(Some("b"), |db| {
            assert!(actor.with_writer(None, |_| Ok(((), false))).is_err());
            db.execute_batch("BEGIN IMMEDIATE; CREATE TABLE absent(x); ROLLBACK;")
                .unwrap();
            Ok(((), true))
        })
        .unwrap();
    actor.with_kernel(true, |_| Ok(())).unwrap();
    assert_eq!(*actor.snapshot(), *snapshot);
    assert!(!epoch.has_changed().unwrap());
    let err = actor
        .with_writer::<()>(None, |db| {
            db.execute_batch(
                "BEGIN IMMEDIATE; CREATE TABLE proof(x); INSERT INTO proof VALUES(1); COMMIT",
            )
            .unwrap();
            Err(ActorError {
                kind: ActorErrorKind::Busy,
                message: "after_commit".into(),
            })
        })
        .unwrap_err();
    assert!(!err.is_transient_lock());
    assert_eq!(actor.current_seq(), 2);
    assert_eq!(*epoch.borrow_and_update(), 2);
    let err = actor.with_kernel(false, |k| -> crate::matter::v10::Result<()> {
        k.db_ref().execute_batch("INSERT INTO proof VALUES(2)")?;
        Err(Error::Sql(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
            None,
        )))
    });
    assert!(matches!(err, Err(Error::Unknown)));
    assert_eq!(actor.current_seq(), 3);
    assert_eq!(*epoch.borrow_and_update(), 3);
    assert_eq!(
        reopen(&actor)
            .query_row("SELECT count(*) FROM proof", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn unfinished_loan_never_leaks_into_next_command() {
    let dir = tempfile::tempdir().unwrap();
    let actor = MatterActor::open(dir.path()).unwrap();
    for prior in [false, true] {
        let err = actor
            .with_writer(None, |db| {
                if prior {
                    db.execute_batch("CREATE TABLE prior(x)").unwrap();
                }
                db.execute_batch("BEGIN IMMEDIATE; CREATE TABLE leaked(x)")
                    .unwrap();
                Ok(((), true))
            })
            .unwrap_err();
        assert!(!err.is_transient_lock());
        assert_eq!(actor.current_seq(), u64::from(prior));
        assert_eq!(
            reopen(&actor)
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name='leaked'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
    }
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = actor.with_writer::<()>(None, |db| {
            db.execute_batch(
                "INSERT INTO prior VALUES(1); BEGIN IMMEDIATE; INSERT INTO prior VALUES(2)",
            )
            .unwrap();
            panic!("borrowed unwind");
        });
    }));
    assert!(panic.is_err());
    assert_eq!(actor.current_seq(), 2);
    actor
        .write(Durability::Strong, |db| {
            db.execute("INSERT INTO prior VALUES(3)", []).unwrap();
            Ok(((), false))
        })
        .unwrap();
    assert_eq!(
        reopen(&actor)
            .query_row("SELECT sum(x) FROM prior", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        4
    );
}

#[test]
fn failed_snapshot_or_unprovable_return_quarantines_writer() {
    for mode in ["snapshot", "cleanup", "replaced"] {
        let dir = tempfile::tempdir().unwrap();
        let actor = MatterActor::open(dir.path()).unwrap();
        let err = actor
            .with_writer(None, |db| {
                match mode {
                    "snapshot" => db
                        .execute_batch(
                            "BEGIN IMMEDIATE; CREATE TABLE committed(x);
                             INSERT INTO workspace_writer VALUES('w',1,'host',60000,'active',0);
                             INSERT INTO logical_conversations(logical_conversation_id,workspace_id,bot_id)
                             VALUES('l','w',CAST(X'80' AS TEXT)); COMMIT",
                        )
                        .unwrap(),
                    "cleanup" => {
                        db.execute_batch("BEGIN IMMEDIATE; CREATE TABLE uncommitted(x)")
                            .unwrap();
                        db.set_limit(rusqlite::limits::Limit::SQLITE_LIMIT_SQL_LENGTH, 5)
                            .unwrap();
                    }
                    _ => db.authorizer(
                        None::<
                            fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization,
                        >,
                    ),
                }
                Ok(((), false))
            })
            .unwrap_err();
        assert!(!err.is_transient_lock());
        assert_eq!(actor.current_seq(), 0);
        assert_eq!(actor.snapshot().auth_epoch, 1);
        assert_eq!(*actor.subscribe_auth_epoch().borrow(), 1);
        assert!(actor.snapshot_checked().is_err());
        let calls = Arc::new(AtomicUsize::new(0));
        let n = calls.clone();
        assert!(
            actor
                .write(Durability::Strong, move |_| {
                    n.fetch_add(1, Ordering::Relaxed);
                    Ok(((), false))
                })
                .is_err()
        );
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        actor.shutdown();
        let rows = reopen(&actor)
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name IN ('committed','uncommitted')",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        eprintln!("return={mode} err={err:?} committed_rows={rows} next_calls=0");
        assert_eq!(rows, i64::from(mode == "snapshot"));
    }
}

#[test]
fn exit_after_commit_before_receipt_reopens_one_effect() {
    const MARKER: &str = "PEER_TEST_ACTOR_LOST_REPLY";
    if let Some(home) = std::env::var_os(MARKER) {
        // A disconnected receiver drops the successful payload on the writer
        // thread. Exit right there, without shutdown, destructors or a second write.
        struct Exit;
        impl Drop for Exit {
            fn drop(&mut self) {
                std::process::exit(86);
            }
        }
        let actor = MatterActor::open(Path::new(&home)).unwrap();
        let (reply, rx) = mpsc::sync_channel(1);
        drop(rx);
        actor.tx.send(ActorCmd::Write{
            durability:Durability::Strong,
            op:Box::new(|db|{
                db.execute("UPDATE workspace_writer SET projection_seq=projection_seq+1 WHERE workspace_id='lost'",[]).unwrap();
                Ok((Box::new(Exit),true))
            }),reply
        }).unwrap();
        actor.shutdown();
        panic!("successful reply was never delivered to the closed channel");
    }
    let dir = tempfile::tempdir().unwrap();
    let mut kernel = MatterKernelV10::open_live(dir.path()).unwrap();
    let logical = kernel
        .initialize_workspace(
            Fence {
                workspace: "lost",
                owner: "host",
                generation: 1,
                now: 1000,
            },
            60000,
            "bot",
        )
        .unwrap();
    drop(kernel);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "matter::v10::actor::atomicity::exit_after_commit_before_receipt_reopens_one_effect",
        ])
        .env(MARKER, dir.path())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(86));
    let db = Connection::open_with_flags(
        dir.path().join(crate::matter::MATTER_DATABASE),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(
        db.query_row(
            "SELECT projection_seq FROM workspace_writer WHERE workspace_id='lost'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    let actor = MatterActor::open(dir.path()).unwrap();
    assert_eq!(
        actor.read_logical_for_bot("lost", "bot").unwrap(),
        Some(logical)
    );
    actor.write(Durability::Strong,|db|{
        assert_eq!(db.execute("UPDATE workspace_writer SET lease_until=70000 WHERE workspace_id='lost' AND projection_seq=1",[]).unwrap(),1);
        Ok(((),false))
    }).unwrap();
    assert_eq!(
        reopen(&actor)
            .query_row(
                "SELECT projection_seq FROM workspace_writer WHERE workspace_id='lost'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn published_batch_tracks_main_rows_and_preserves_unaffected_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let actor = MatterActor::open(dir.path()).unwrap();
    actor.write(Durability::Strong,|db|{
        db.execute_batch("INSERT INTO workspace_writer VALUES('w',1,'host',60000,'active',0);
                          INSERT INTO logical_conversations(logical_conversation_id,workspace_id,bot_id)
                          VALUES('l','w','b')").unwrap();
        Ok(((),true))
    }).unwrap();
    let original = actor.snapshot();
    assert_eq!(original.roster.get(&("w".into(), "b".into())).unwrap(), "l");
    actor
        .write(Durability::Transient, |db| {
            db.execute("UPDATE workspace_writer SET lease_until=70000", [])
                .unwrap();
            Ok(((), false))
        })
        .unwrap();
    assert!(Arc::ptr_eq(&actor.snapshot().roster, &original.roster));
    for name in ["c", "d"] {
        actor
            .write(Durability::Strong, move |db| {
                db.prepare_cached("UPDATE logical_conversations SET bot_id=?")
                    .unwrap()
                    .execute([name])
                    .unwrap();
                Ok(((), true))
            })
            .unwrap();
        assert_eq!(
            actor
                .snapshot()
                .roster
                .get(&("w".into(), name.into()))
                .unwrap(),
            "l"
        );
        assert_eq!(original.roster.get(&("w".into(), "b".into())).unwrap(), "l");
    }
    assert_eq!((actor.current_seq(), actor.snapshot().auth_epoch), (4, 3));
}
