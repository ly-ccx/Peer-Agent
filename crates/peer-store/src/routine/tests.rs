use super::*;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn routine_v1_migration_retains_order_reservations_and_due_keys() {
    let home = tempdir().unwrap();
    let store = RoutineStore::new(home.path());
    store.transaction(|_| Ok::<_, StoreError>(())).unwrap();
    let db = Connection::open(home.path().join("routines").join(DATABASE)).unwrap();
    db.execute_batch(
        "DROP INDEX run_queued;
         DROP INDEX routine_due_id;
         CREATE INDEX routine_due ON routine(due) WHERE due IS NOT NULL;
         PRAGMA user_version=1;",
    )
    .unwrap();
    for (id, due) in [
        ("b", Some("2030-01-01T00:00:00.000Z")),
        ("a", Some("2030-01-01T00:00:00.000Z")),
        ("future", Some("2030-01-01T00:00:01.000Z")),
        ("disabled", None),
    ] {
        db.execute("INSERT INTO routine VALUES (?1,?2,'{}')", params![id, due])
            .unwrap();
    }
    for (id, routine, status, reserved, key) in [
        ("active", "a", "running", true, "timed:a:1:old"),
        ("deferred", "a", "queued", false, "timed:a:1:next"),
        ("skipped", "a", "skipped", false, "busy"),
        ("reserved", "b", "queued", true, "manual"),
    ] {
        let data = json!({"id":id,"routineId":routine,"definitionRevision":1,
            "scheduledFor":"2030-01-01T00:00:00.000Z","status":status});
        db.execute(
            "INSERT INTO run VALUES (?1,?2,?3,?4,?2,?5,NULL)",
            params![id, routine, key, reserved, data.to_string()],
        )
        .unwrap();
    }
    drop(db);
    store
        .transaction(|tx| -> Result<()> {
            let at = "2030-01-01T00:00:00.000Z";
            assert_eq!(
                tx.due(at)?,
                [(at.into(), "a".into()), (at.into(), "b".into())]
            );
            assert_eq!(
                tx.next_due(at)?.as_deref(),
                Some("2030-01-01T00:00:01.000Z")
            );
            let queued = |paused| -> Result<Vec<_>> {
                Ok(tx
                    .queued_runs(paused)?
                    .into_iter()
                    .map(|(run, active)| (run.id, active))
                    .collect())
            };
            assert_eq!(
                queued(false)?,
                [("deferred".into(), false), ("reserved".into(), true)]
            );
            assert_eq!(queued(true)?, [("reserved".into(), true)]);
            assert_eq!(tx.latest_run("a")?.unwrap().id, "skipped");
            assert_eq!(tx.active_run("a")?.unwrap().id, "active");
            let mut newer = tx.run("deferred")?.unwrap();
            assert!(newer.snapshot.is_none());
            newer.id = "replacement".into();
            tx.defer_latest(&newer, "timed:a:1:replacement", "a")?;
            assert_eq!(
                tx.run("deferred")?.unwrap().status,
                RoutineRunStatus::Skipped
            );
            assert_eq!(
                queued(false)?,
                [("reserved".into(), true), ("replacement".into(), false)]
            );
            newer.status = RoutineRunStatus::Cancelled;
            tx.put_run(&newer)?;
            assert_eq!(queued(false)?, [("reserved".into(), true)]);
            Ok(())
        })
        .unwrap();
}
