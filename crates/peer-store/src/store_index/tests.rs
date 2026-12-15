use super::*;
use crate::ConversationStore;
use serde_json::json;
use std::{
    collections::HashMap,
    io::{BufWriter, Write},
    time::Instant,
};
fn fixture(home: &Path, entities: usize, messages: usize, padding: usize) {
    let conversations = log::directory(&home.join("conversations")).unwrap();
    let mut index = BufWriter::new(File::create(conversations.join("index.jsonl")).unwrap());
    for i in 0..entities {
        // 561 * 117 + 18 * 54 + 59 = 66,668 nodes including roots and arrays.
        let nodes = if entities == 580 {
            match i {
                0..=560 => 110,
                561..=578 => 47,
                _ => 52,
            }
        } else {
            100
        };
        let meta = json!({"id":format!("c{i}"),"messageCount":if i==0{messages}else{0},"contentRevision":if i==0{messages}else{0},"status":"active","nodes":vec![0;nodes],"padding":"x".repeat(padding)});
        writeln!(index, "{meta}").unwrap();
    }
    let mut body = BufWriter::new(File::create(conversations.join("c0.jsonl")).unwrap());
    for i in 0..messages {
        let mut bytes=json!({"id":format!("m{i}"),"kind":"agent_turn","turnKind":"user","turnId":format!("t{i}"),"replyTo":[format!("input-{i}")],"meta":{"diagnosticTiming":{"outcome":"done"}}}).to_string().into_bytes();
        bytes.resize(1023, b' ');
        bytes.push(b'\n');
        body.write_all(&bytes).unwrap();
    }
}
#[test]
fn projection_reopens_and_recovers() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fixture(home, 580, 12740, 0);
    File::create(home.join(DB)).unwrap();
    let store = ConversationStore::new(home);
    for damage in [Some(vec![]), Some(vec![89; 4096]), None] {
        maintain(home).unwrap();
        let (rows, cursor) = tail::page(&store, "c0", None, 50).unwrap();
        assert_eq!(rows[0]["id"], "m12690");
        assert_eq!(
            tail::page(&store, "c0", cursor.as_deref(), 50).unwrap().0[49]["id"],
            "m12689"
        );
        assert!(tail::page(&store, "c0", Some("p1.80.invalid"), 50).is_err());
        let receipts = store
            .input_receipts(
                "c0",
                &HashMap::from([
                    ("input-100".into(), None),
                    ("input-101".into(), Some("t100".into())),
                ]),
            )
            .unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0]["id"], "m100");
        if let Some(bytes) = damage {
            fs::write(home.join(DB), bytes).unwrap();
        }
    }
    let db = open(home).unwrap();
    db.0.execute_batch("PRAGMA ignore_check_constraints=ON; UPDATE schema_meta SET version=2;")
        .unwrap();
    drop(db);
    assert_eq!(maintain(home), Err(StoreError::VersionChanged));
}
#[test]
fn strict_shard_names() {
    for good in [
        "requests.jsonl",
        "requests-2027-01.jsonl",
        "requests-2026-12.jsonl",
    ] {
        assert!(monthly::shard(good))
    }
    for bad in [
        "requests-0000-01.jsonl",
        "requests-2027-06.jsonl.tmp",
        "requests-2026-13.jsonl",
        "requests-2026-00.jsonl",
        "requests-2026-2.jsonl",
        "requests-2026-+2.jsonl",
    ] {
        assert!(!monthly::shard(bad))
    }
}
#[test]
fn settlement_excludes_nonterminal_attempts() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fixture(home, 1, 6, 0);
    let path = home.join("conversations/c0.jsonl");
    let mut file = File::create(path).unwrap();
    for (i, meta) in [
        json!({"httpStatus":429}),
        json!({"errorCode":"model_auth_rejected"}),
        json!({"inputAdmissionHeld":true}),
        json!({"inputAutoRetryHeld":true}),
        json!({"errorCode":"config_lock_busy"}),
        json!({}),
    ]
    .into_iter()
    .enumerate()
    {
        writeln!(file,"{}",json!({"id":format!("m{i}"),"kind":"system_card","card":"agent_unavailable","turnKind":"user","turnId":format!("t{i}"),"replyTo":["input-1"],"meta":meta})).unwrap()
    }
    drop(file);
    maintain(home).unwrap();
    let store = ConversationStore::new(home);
    let receipts = store
        .input_receipts("c0", &HashMap::from([("input-1".into(), None)]))
        .unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0]["id"], "m5");
}
pub(crate) fn measure(name: &str, mut work: impl FnMut(u64)) {
    let mut values = Vec::new();
    let mut seed = 479u64;
    for i in 0..1100 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let start = Instant::now();
        work(seed >> 16);
        if i >= 100 {
            values.push(start.elapsed().as_nanos() as f64 / 1e6)
        }
    }
    values.sort_by(f64::total_cmp);
    eprintln!(
        "{name} ms p50/p95/p99/max {:?}",
        [499, 949, 989, 999].map(|i| values[i])
    );
}
#[test]
#[ignore = "isolated ADR 161 release benchmark"]
fn release_capacity() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fixture(home, 5000, 100000, 3400);
    // Generate the exact same bytes through real rotations without timing setup.
    let path = home.join("conversations/c0.jsonl");
    let bytes = fs::read(&path).unwrap();
    let span = 2000 * 1024;
    fs::write(&path, &bytes[..span]).unwrap();
    for (i, chunk) in bytes.chunks_exact(span).enumerate().skip(1) {
        crate::segments::append(
            &path,
            (i * 2000) as u64,
            &files::identity(&path).unwrap(),
            chunk,
            None,
        )
        .unwrap();
    }
    drop(bytes);
    assert_eq!(
        crate::segments::layout(&path).unwrap().unwrap().seals.len(),
        49
    );
    let start = Instant::now();
    maintain(home).unwrap();
    eprintln!("sqlite={} build={:?}", rusqlite::version(), start.elapsed());
    let store = ConversationStore::new(home);
    measure("metadata", |n| {
        assert!(
            store
                .read_metadata(&format!("c{}", n % 5000))
                .unwrap()
                .metadata
                .is_some()
        )
    });
    measure("update", |n| {
        assert!(
            store
                .update_title(&format!("c{}", n % 5000), "updated", None)
                .unwrap()
                .is_some()
        )
    });
    let trace = |name: &str| {
        tail::READS.with(|r| {
            let reads = r.take();
            let first = reads.iter().map(|r| r.0).min().unwrap();
            let total: usize = reads.iter().map(|r| r.1).sum();
            eprintln!(
                "{name} reads={} minimum_offset={first} bytes={total}",
                reads.len()
            );
            assert!(first > 0);
        });
    };
    measure("latest", |_| {
        assert_eq!(tail::page(&store, "c0", None, 50).unwrap().0.len(), 50)
    });
    trace("latest");
    measure("before", |n| {
        assert_eq!(
            tail::page(&store, "c0", Some(&format!("m{}", 100 + n % 99900)), 50)
                .unwrap()
                .0
                .len(),
            50
        )
    });
    trace("before");
    measure("settlement", |n| {
        let attempts = (0..10)
            .map(|i| (format!("input-{}", (n + i) % 99999 + 1), None))
            .collect();
        assert_eq!(store.input_receipts("c0", &attempts).unwrap().len(), 10);
    });
    trace("settlement");
}

#[test]
#[ignore = "isolated higher capacity tier"]
fn release_large_index() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fixture(home, 100000, 0, 100);
    let start = Instant::now();
    maintain(home).unwrap();
    eprintln!("large index build={:?}", start.elapsed());
    let store = ConversationStore::new(home);
    measure("large metadata", |n| {
        assert!(
            store
                .read_metadata(&format!("c{}", n % 100000))
                .unwrap()
                .metadata
                .is_some()
        )
    });
    measure("large update", |n| {
        assert!(
            store
                .update_title(&format!("c{}", n % 100000), "updated", None)
                .unwrap()
                .is_some()
        )
    });
}
#[test]
fn append_after_legacy_seal_and_rebuild() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fixture(home, 2, 2000, 0);
    let old = home.join("conversations/c0.jsonl");
    let original = fs::read(&old).unwrap();
    maintain(home).unwrap();
    let store = ConversationStore::new(home);
    let at = "2026-12-14T18:41:00Z";
    store.update_title("c0", "archived history", None).unwrap();
    store
        .append_message_idempotent(
            "c0",
            &json!({"id":"m2000","role":"user","content":"new","at":at}),
            at,
            None,
        )
        .unwrap();
    assert_eq!(fs::read(&old).unwrap(), original);
    assert_eq!(
        fs::read(home.join("conversations/c0/seg-000001.jsonl")).unwrap(),
        original
    );
    for i in 0..2 {
        if i == 1 {
            pool::evict(home);
            fs::write(home.join(DB), []).unwrap();
            maintain(home).unwrap();
        }
        assert_eq!(
            tail::page(&store, "c0", None, 2).unwrap().0[0]["id"],
            "m1999"
        );
        assert_eq!(
            tail::exact(&store, "c0", "m2000").unwrap().history.messages[0]["content"],
            "new"
        );
        assert_eq!(
            store.read_metadata("c0").unwrap().metadata.unwrap()["title"],
            "archived history"
        );
    }
}

#[test]
fn corrupt_wal_is_retained_and_busy_generation_is_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fixture(home, 2, 10, 0);
    maintain(home).unwrap();
    let db = open(home).unwrap();
    db.0.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(maintain(home).is_err());
    assert!(
        !fs::read_dir(home)
            .unwrap()
            .flatten()
            .any(|f| f.file_name().to_string_lossy().contains(".corrupt-"))
    );
    db.0.execute_batch("ROLLBACK").unwrap();
    drop(db);
    fs::write(home.join("store-index.sqlite-wal"), [0x5a; 256]).unwrap();
    maintain(home).unwrap();
    assert!(fs::read_dir(home).unwrap().flatten().any(|f| {
        f.file_name()
            .to_string_lossy()
            .starts_with("store-index.sqlite-wal.corrupt-")
    }));
    let store = ConversationStore::new(home);
    assert_eq!(tail::page(&store, "c0", None, 5).unwrap().0.len(), 5);
}
#[test]
fn entity_tombstone_and_goal_survive_database_loss() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fixture(home, 2, 0, 0);
    let plans = log::directory(&home.join("goal-plans"))
        .unwrap()
        .join("index.jsonl");
    let mut goal = json!({"planId":"plan","conversationId":"c0","status":"pending"});
    log::replace_records(&plans, &[goal.clone()], None).unwrap();
    let conversations = home.join("conversations/index.jsonl");
    let base = fs::read(&conversations).unwrap();
    maintain(home).unwrap();
    goal["status"] = json!("active");
    log::replace_records(&plans, &[goal.clone()], None).unwrap();
    log::stage_edit(&conversations, None, |row| Ok(row["id"] != "c1"))
        .unwrap()
        .publish(None)
        .unwrap();
    assert_eq!(fs::read(&conversations).unwrap(), base);
    fs::write(home.join(DB), []).unwrap();
    assert_eq!(log::read_records(&conversations, None).unwrap().len(), 1);
    maintain(home).unwrap();
    let db = open(home).unwrap();
    assert_eq!(
        db.0.query_row(
            "SELECT revision FROM conversations_index WHERE conversation_id='c1' AND deleted=1",
            [],
            |r| r.get::<_, u64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(super::goal(&plans, "plan"), Some(goal));
}

#[test]
fn full_database_is_preserved_and_damaged_btree_is_replayed() {
    use std::io::{Seek, SeekFrom};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fixture(home, 20, 200, 0);
    maintain(home).unwrap();
    let db = open(home).unwrap();
    db.0.execute_batch("PRAGMA max_page_count=1").unwrap();
    let error =
        db.0.execute_batch("CREATE TABLE large_item AS SELECT zeroblob(4194304) AS payload")
            .unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DiskFull)
    );
    assert_eq!(sql(error), StoreError::ReadFailed);
    drop(db);
    maintain(home).unwrap();
    assert!(
        !fs::read_dir(home)
            .unwrap()
            .flatten()
            .any(|f| f.file_name().to_string_lossy().contains(".corrupt-"))
    );
    let db = open(home).unwrap();
    let offset = db.0.query_row("SELECT (rootpage-1)*page_size FROM sqlite_master,pragma_page_size WHERE name='conversation_tail_index'",[], |r|r.get::<_, u64>(0)).unwrap();
    drop(db);
    pool::evict(home);
    let mut file = File::options().write(true).open(home.join(DB)).unwrap();
    file.seek(SeekFrom::Start(offset)).unwrap();
    file.write_all(&[0x77; 128]).unwrap();
    file.sync_all().unwrap();
    drop(file);
    maintain(home).unwrap();
    assert!(fs::read_dir(home).unwrap().flatten().any(|f| {
        f.file_name()
            .to_string_lossy()
            .starts_with("store-index.sqlite.corrupt-")
    }));
    assert_eq!(
        tail::page(&ConversationStore::new(home), "c0", None, 50)
            .unwrap()
            .0[49]["id"],
        "m199"
    );
}

#[test]
fn goals_by_id_covers_point_lookup_revision_and_delete() {
    let tmp = tempfile::tempdir().unwrap();
    maintain(tmp.path()).unwrap();
    let db = open(tmp.path()).unwrap();
    assert_eq!(
        db.0.query_row("PRAGMA trusted_schema", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
    for query in [
        "SELECT payload FROM goals_index WHERE goal_id=? AND status<>'__deleted__' LIMIT 1",
        "SELECT revision FROM goals_index WHERE goal_id=?",
        "DELETE FROM goals_index WHERE goal_id=?",
    ] {
        let mut stmt =
            db.0.prepare(&format!("EXPLAIN QUERY PLAN {query}"))
                .unwrap();
        let details = stmt
            .query_map(["plan"], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        // SQLite can satisfy the DELETE key search from the secondary
        // index alone; SELECT payload and revision require the table too.
        eprintln!("{query}: {details:?}");
        assert!(
            details.iter().any(|detail| matches!(
                detail.as_str(),
                "SEARCH goals_index USING INDEX goals_by_id (goal_id=?)"
                    | "SEARCH goals_index USING COVERING INDEX goals_by_id (goal_id=?)"
            )),
            "{details:?}"
        );
        assert!(
            details.iter().all(|detail| !detail.contains("SCAN")),
            "{details:?}"
        );
    }
    db.0.execute_batch("DROP INDEX goals_by_id").unwrap();
    drop(db);
    maintain(tmp.path()).unwrap();
    assert!(open(tmp.path()).is_ok());
}

#[test]
fn unreferenced_partial_entity_survives_scan_rebuild_and_next_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fixture(home, 1, 0, 0);
    maintain(home).unwrap();
    let store = ConversationStore::new(home);
    store.update_title("c0", "committed", None).unwrap();
    let index = home.join("conversations/index.jsonl");
    let event = home
        .join("store-events/conversation")
        .join(format!("{:x}.jsonl", Sha256::digest(b"c0")));
    let mut file = File::options().append(true).open(&event).unwrap();
    file.write_all(br#"{"broken":"#).unwrap();
    file.sync_all().unwrap();
    drop(file);
    let damaged = fs::read(&event).unwrap();
    for title in ["committed", "continued"] {
        let mut rows = Vec::new();
        entities::scan(&index, None, |_, row| {
            rows.push(row.unwrap());
            Ok(())
        })
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["title"], title);
        pool::evict(home);
        fs::write(home.join(DB), []).unwrap();
        maintain(home).unwrap();
        let db = open(home).unwrap();
        assert!(ready(&db.0).unwrap());
        assert_eq!(db.0.query_row("SELECT json_extract(payload,'$.title') FROM conversations_index WHERE conversation_id='c0'",[], |r|r.get::<_,String>(0)).unwrap(),title);
        drop(db);
        if title == "committed" {
            store.update_title("c0", "continued", None).unwrap();
        }
    }
    assert!(fs::read(event).unwrap().starts_with(&damaged));
    // The commit stream itself must never admit a torn publication.
    let commits = home.join("store-events/conversation/commits.jsonl");
    File::options()
        .append(true)
        .open(commits)
        .unwrap()
        .write_all(b"{")
        .unwrap();
    pool::evict(home);
    fs::write(home.join(DB), []).unwrap();
    assert!(maintain(home).is_err());
    assert!(open(home).is_err());
}

#[test]
fn prepared_approval_is_invisible_until_publish_and_never_waits_for_sqlite() {
    use crate::{ApprovalStore, HostApproval, WorkerApproval};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    maintain(home).unwrap();
    let db = open(home).unwrap();
    db.0.execute_batch("BEGIN IMMEDIATE").unwrap();
    let store = ApprovalStore::new(home);
    let prepared = store
        .prepare_worker_mirror(
            &HostApproval {
                approval_id: "challenge",
                workspace_id: Some("workspace"),
                conversation_id: "conversation",
                stream_id: "stream",
                plan_id: Some("plan"),
                session_id: Some("session"),
                capability_id: "local.shell.exec",
                args_digest: &"a".repeat(64),
                policy_revision: "3",
                created_at: "2026-12-14T12:00:00Z",
                deadline_at: Some("2026-12-14T12:02:00Z"),
            },
            WorkerApproval {
                tool_call_id: "call",
                review: Some("inspect"),
                risk_level: None,
                allowed_decisions: &json!(["allow_once", "deny"]),
                task_name: None,
                matter_id: None,
                matter_dispatch_operation: None,
            },
        )
        .unwrap();
    let challenge = prepared.challenge().clone();
    assert!(store.list(Some("workspace"), None).unwrap().is_empty());
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        scope.spawn(move || tx.send(prepared.publish()).unwrap());
        let result = rx.recv_timeout(std::time::Duration::from_secs(2));
        db.0.execute_batch("ROLLBACK").unwrap();
        assert_eq!(result.unwrap().unwrap(), challenge);
    });
    assert_eq!(
        store.list(Some("workspace"), None).unwrap(),
        vec![challenge]
    );
}

#[test]
fn legacy_publication_during_import_keeps_first_event_at_revision_one() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    fixture(home, 1, 0, 0);
    let directory = home.join("conversations");
    let records =
        crate::conversation_records::ConversationRecords::open(&directory, "c0", None).unwrap();
    // A snapshot writer selected the legacy path before the maintenance lease
    // was released. The projection becomes available only after publication.
    maintain(home).unwrap();
    let mut meta = records.row.metadata.clone();
    meta["messageCount"] = json!(1);
    meta["contentRevision"] = json!(1);
    let encoded = log::encode_record(&meta).unwrap();
    let message = json!({"id":"m1","role":"user","content":"hello"});
    let line = log::encode_record(&message).unwrap();
    fs::write(&records.body, &line).unwrap();
    fs::write(&records.index, &encoded).unwrap();
    published(&records, &meta, &encoded, &message, &line).unwrap();
    let store = ConversationStore::new(home);
    store
        .update_title("c0", "after import", None)
        .unwrap()
        .unwrap();
    let rows = log::read_records(&records.index, None).unwrap();
    assert_eq!(rows[0]["title"], "after import");
    assert_eq!(rows[0]["messageCount"], 1);
    pool::evict(home);
    fs::write(home.join(DB), []).unwrap();
    maintain(home).unwrap();
    assert_eq!(
        open(home)
            .unwrap()
            .0
            .query_row(
                "SELECT revision FROM conversations_index WHERE conversation_id='c0'",
                [],
                |r| r.get::<_, u64>(0)
            )
            .unwrap(),
        1
    );
}

mod disk_pressure {
    use super::*;

    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    const LOW: DiskSpace = space(18 * GIB, 140 * GIB);
    const CRITICAL: DiskSpace = space(128 * MIB, 4 * GIB);
    const TOO_SMALL: DiskSpace = space(8 * MIB, 40 * MIB);

    const fn space(available_bytes: u64, total_bytes: u64) -> DiskSpace {
        DiskSpace {
            available_bytes,
            total_bytes,
        }
    }

    #[test]
    fn rebuild_admission_by_reason_and_headroom() {
        use RebuildReason::*;
        let reasons = [Missing, Corrupt, SchemaUnready, StaleSource, NonEssential];
        let essential = [true, true, true, true, false];
        let recovery = [true, true, false, false, false];
        for (disk, bytes, expected) in [
            (space(50 * GIB, 200 * GIB), 0, [true; 5]),
            (space(15 * GIB, 100 * GIB), 0, [true; 5]),
            (space(18 * GIB, 143 * GIB), 0, essential),
            (space(108 * GIB, 1000 * GIB), 0, essential),
            (space(128 * MIB, 2560 * MIB), 0, essential),
            (space(512 * MIB, 20 * GIB), 0, essential),
            (CRITICAL, 0, recovery),
            (space(128 * MIB, 0), 0, recovery),
            (TOO_SMALL, 0, [false; 5]),
            (space(16 * MIB, 40 * MIB), 0, [true; 5]),
            (space(30 * MIB, 100 * MIB), 20 * MIB, [false; 5]),
            (space(44 * MIB, 100 * MIB), 20 * MIB, [true; 5]),
            (LOW, u64::MAX, [false; 5]),
        ] {
            assert_eq!(
                reasons.map(|reason| can_rebuild(disk, bytes, reason)),
                expected,
                "{disk:?}, db_bytes={bytes}"
            );
        }
        assert_eq!(space(128 * MIB, 0).free_ratio(), 0.0);
    }

    fn run(home: &Path, disk: DiskSpace, force: bool) -> Result<()> {
        let result = maintain_with_space(home, |_| Ok(disk), force);
        for entry in fs::read_dir(home).unwrap() {
            let name = entry.unwrap().file_name();
            assert!(
                !name.to_string_lossy().starts_with(".store-index-"),
                "{name:?}"
            );
        }
        result
    }

    fn generation(home: &Path) -> i64 {
        open(home)
            .unwrap()
            .0
            .query_row("SELECT generation FROM schema_meta", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn missing_required_index_waits_only_at_critical_pressure() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        run(home, LOW, false).unwrap();
        open(home)
            .unwrap()
            .0
            .execute_batch("DROP INDEX goals_by_id")
            .unwrap();
        assert_eq!(run(home, CRITICAL, false), Err(StoreError::ReadFailed));
        assert!(matches!(open(home), Err(StoreError::VersionChanged)));
        run(home, LOW, false).unwrap();
        assert!(open(home).is_ok());
    }

    #[test]
    fn first_snapshot_catches_up_after_critical_pressure() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        run(home, LOW, false).unwrap();
        let before = generation(home);
        let row = ConversationStore::new(home)
            .create(
                &crate::NewConversation {
                    title: "first",
                    workspace_path: None,
                    mode: "chat",
                    created_at: "2026-12-14T12:00:00Z",
                },
                None,
            )
            .unwrap();
        let id = row["id"].as_str().unwrap();
        let file = home.join("conversations/index.jsonl");
        assert!(needs_refresh(home));
        assert_eq!(run(home, CRITICAL, false), Err(StoreError::ReadFailed));
        assert_eq!(generation(home), before);
        assert!(needs_refresh(home));
        assert!(metadata(&file, id).is_none());
        run(home, LOW, false).unwrap();
        assert!(metadata(&file, id).is_some());
        assert!(!needs_refresh(home));
    }

    #[test]
    fn current_generation_skips_optional_rebuild_on_low_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        run(home, LOW, false).unwrap();
        let before = generation(home);
        run(home, LOW, false).unwrap();
        assert_eq!(run(home, LOW, true), Err(StoreError::ReadFailed));
        assert_eq!(generation(home), before);
    }

    #[test]
    fn insufficient_headroom_blocks_creation_and_preserves_corrupt_file_for_retry() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let path = home.join(DB);
        assert_eq!(run(home, TOO_SMALL, false), Err(StoreError::ReadFailed));
        assert!(!path.exists());
        for bytes in [vec![], vec![89; 4096]] {
            fs::write(&path, &bytes).unwrap();
            assert_eq!(run(home, TOO_SMALL, false), Err(StoreError::ReadFailed));
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        run(home, CRITICAL, false).unwrap();
        assert!(open(home).is_ok());
    }
}

fn cold_history(home: &Path, count: usize, seals: usize) -> Vec<Value> {
    fixture(home, 1, count, 0);
    let path = home.join("conversations/c0.jsonl");
    let rows: Vec<_> = (0..count)
        .map(|i| json!({"id":format!("m{i}"),"role":"user","content":format!("message {i}")}))
        .collect();
    let encode = |rows: &[Value]| {
        rows.iter()
            .flat_map(|row| log::encode_record(row).unwrap())
            .collect::<Vec<_>>()
    };
    fs::write(&path, encode(&rows[..count.min(2000)])).unwrap();
    for segment in 1..=seals {
        let start = segment * 2000;
        crate::segments::append(
            &path,
            start as u64,
            &files::identity(&path).unwrap(),
            &encode(&rows[start..count.min(start + 2000)]),
            None,
        )
        .unwrap();
    }
    assert_eq!(
        crate::segments::layout(&path)
            .unwrap()
            .map_or(0, |l| l.seals.len()),
        seals
    );
    rows
}

fn check_cold_pages(home: &Path, expected: &[Value]) {
    assert!(!home.join(DB).exists());
    let store = ConversationStore::new(home);
    let mut cursor = None;
    let mut end = expected.len();
    while end > 0 {
        let start = end.saturating_sub(50);
        let now = Instant::now();
        let page = store
            .read_public_conversation_window("c0", Some(50), cursor.as_deref(), false)
            .unwrap()
            .unwrap();
        let rows = page["window"].as_array().unwrap();
        if end == expected.len() {
            eprintln!("cold first page {end}: {:?}", now.elapsed());
            assert_eq!(rows.last().unwrap()["id"], expected[end - 1]["id"]);
        }
        assert_eq!(page["meta"]["messageCount"], expected.len());
        assert_eq!(rows, &expected[start..end]);
        assert_eq!(page["hasMore"], start != 0);
        cursor = page["cursor"].as_str().map(str::to_owned);
        assert_eq!(cursor.is_some(), start != 0);
        end = start;
    }
}

#[test]
fn cold_pages_include_active_suffix_before_and_after_append() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let mut rows = cold_history(home, 2056, 1);
    check_cold_pages(home, &rows);
    let at = "2026-12-14T18:41:00Z";
    let next = json!({"id":"m2056","role":"user","content":"new","at":at});
    ConversationStore::new(home)
        .append_message_idempotent("c0", &next, at, None)
        .unwrap();
    rows.push(next);
    check_cold_pages(home, &rows);
}

#[test]
fn cold_pages_cover_legacy_empty_active_and_multiple_seals() {
    for (count, seals) in [(2000, 0), (2000, 1), (2001, 1), (4056, 2)] {
        let tmp = tempfile::tempdir().unwrap();
        let rows = cold_history(tmp.path(), count, seals);
        check_cold_pages(tmp.path(), &rows);
    }
}
