use super::*;
use crate::matter::{MATTER_DATABASE, MIGRATIONS, MatterStore};

fn schema(db: &Connection) -> Result<()> {
    db.execute_batch(include_str!("../../event_waits.sql"))?;
    db.execute_batch(include_str!("retained.sql"))?;
    db.execute_batch(include_str!("../../dossier.sql"))?;
    db.execute_batch(include_str!("../../collaboration_bus.sql"))?;
    db.execute_batch(
        "ALTER TABLE matter_run_leases ADD COLUMN follow_up_epoch INTEGER NOT NULL DEFAULT 0;",
    )?;
    for (_, sql) in MIGRATIONS
        .iter()
        .flatten()
        .filter(|(v, _)| matches!(v, 5 | 7 | 8))
    {
        db.execute_batch(sql)?;
    }
    db.execute_batch(include_str!("../schema.sql"))?;
    Ok(())
}
fn signature(db: &Connection) -> Result<String> {
    let mut h = Sha256::new();
    let mut q = db.prepare(
        "SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY
      type,name",
    )?;
    for s in q.query_map([], |r| r.get::<_, String>(0))? {
        h.update(s?.as_bytes());
        h.update([0]);
    }
    Ok(format!("{:x}", h.finalize()))
}
fn migration_checksum(source: &str, target: &str) -> String {
    hash(format!("v9:{source}:v10:{target}").as_bytes())
}
fn baseline() -> Result<String> {
    let db = Connection::open_in_memory()?;
    for sql in [
        include_str!("../../schema.sql"),
        include_str!("../../dossier.sql"),
        include_str!("../../collaboration_bus.sql"),
        "ALTER TABLE matter_run_leases ADD COLUMN follow_up_epoch INTEGER NOT NULL DEFAULT 0;",
    ] {
        db.execute_batch(sql)?;
    }
    for (_, sql) in MIGRATIONS.iter().flatten() {
        db.execute_batch(sql)?;
    }
    db.execute_batch("CREATE INDEX idx_event_waits_scope_status_updated ON event_waits(scope,status,updated_at DESC);
 CREATE INDEX settled_wait_clock ON event_waits(scope,updated_at DESC) WHERE status!='armed';
 CREATE INDEX activity_clock ON matter_activities(created_at DESC,seq DESC,activity_id DESC);")?;
    signature(&db)
}
pub(in crate::matter::v10) fn integrity(db: &Connection) -> Result<()> {
    if db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? != "ok"
        || db.prepare("PRAGMA foreign_key_check")?.exists([])?
    {
        return Err(Error::Corrupt);
    }
    Ok(())
}
pub(in crate::matter::v10) fn validate_full(db: &Connection) -> Result<()> {
    verify_schema(db, true)?;
    integrity(db)
}

pub(in crate::matter::v10) fn validate_live(db: &Connection, path: &Path) -> Result<()> {
    use std::sync::Mutex;
    static CACHE: Mutex<Vec<(String, i64)>> = Mutex::new(Vec::new());
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(Error::Invalid);
    }
    #[cfg(unix)]
    let key = {
        use std::os::unix::fs::MetadataExt;
        format!("{}:{}:{:?}", meta.dev(), meta.ino(), meta.created().ok())
    };
    #[cfg(not(unix))]
    let key = format!(
        "{:?}:{:?}:{}",
        path.canonicalize()?,
        meta.created()?,
        meta.len()
    );
    let tx = db.unchecked_transaction()?;
    let cookie = tx.pragma_query_value(None, "schema_version", |r| r.get::<_, i64>(0))?;
    let mut cache = CACHE.lock().map_err(|_| Error::Corrupt)?;
    let hit = cache.iter().any(|(k, v)| k == &key && *v == cookie);
    // Migration receipts are rows and can change without a schema cookie bump.
    verify_schema(&tx, !hit)?;
    if !hit {
        cache.retain(|(k, _)| k != &key);
        if cache.len() >= 64 {
            cache.remove(0);
        }
        cache.push((key, cookie));
    }
    drop(cache);
    tx.commit()?;
    Ok(())
}

fn verify_schema(db: &Connection, check_signature: bool) -> Result<()> {
    version(db)?;
    let found: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    static EXPECTED: std::sync::OnceLock<(String, String, String, String, String, String)> =
        std::sync::OnceLock::new();
    if EXPECTED.get().is_none() {
        let expected = Connection::open_in_memory()?;
        schema(&expected)?;
        let v10_target = signature(&expected)?;
        let v10_checksum = migration_checksum(&baseline()?, &v10_target);
        expected.execute_batch(crate::matter::v11::V11_MIGRATION_SQL)?;
        let v11_base_target = signature(&expected)?;
        let v11_base_checksum =
            crate::matter::v11::v11_migration_checksum(&v10_target, &v11_base_target);
        expected.execute_batch(crate::matter::v11::V11_SCHEDULER_EXT_SQL)?;
        let v11_ext_target = signature(&expected)?;
        let v11_ext_checksum = crate::matter::v11::v11_scheduler_checksum(&v11_ext_target);
        let _ = EXPECTED.set((
            v10_target,
            v10_checksum,
            v11_base_target,
            v11_base_checksum,
            v11_ext_target,
            v11_ext_checksum,
        ));
    }
    let (v10_hash, v10_checksum, v11_base_hash, v11_base_checksum, v11_ext_hash, v11_ext_checksum) =
        EXPECTED.get().ok_or(Error::Corrupt)?;
    if !db
        .prepare("SELECT 1 FROM schema_migrations WHERE version=10 AND checksum=?")?
        .exists([v10_checksum])?
    {
        return Err(Error::Corrupt);
    }
    match found {
        10 => {
            if check_signature && signature(db)? != *v10_hash {
                return Err(Error::Corrupt);
            }
        }
        11 => {
            let has_ext_checksum = db
                .prepare("SELECT 1 FROM schema_migrations WHERE version=11 AND checksum=?")?
                .exists([v11_ext_checksum])?;
            let has_base_checksum = !has_ext_checksum
                && db
                    .prepare("SELECT 1 FROM schema_migrations WHERE version=11 AND checksum=?")?
                    .exists([v11_base_checksum])?;
            if !has_ext_checksum && !has_base_checksum {
                return Err(Error::Corrupt);
            }
            if check_signature {
                let sig = signature(db)?;
                let expected_sig = if has_ext_checksum {
                    v11_ext_hash
                } else {
                    v11_base_hash
                };
                if sig != *expected_sig {
                    return Err(Error::Corrupt);
                }
            }
        }
        other => return Err(Error::Version(other)),
    }
    Ok(())
}
pub(in crate::matter::v10) fn connect(path: &Path) -> Result<Connection> {
    open(path, false)
}
fn open(path: &Path, fresh: bool) -> Result<Connection> {
    let db = Connection::open_with_flags(
        path.parent()
            .ok_or(Error::Invalid)?
            .canonicalize()?
            .join(path.file_name().ok_or(Error::Invalid)?),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.execute_batch("PRAGMA busy_timeout=5000; PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;")?;
    if !fresh {
        version(&db)?;
    }
    let mode: String = if fresh {
        db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?
    } else {
        db.pragma_query_value(None, "journal_mode", |r| r.get(0))?
    };
    if mode != "wal" {
        return Err(Error::Corrupt);
    }
    Ok(db)
}
/// Publish a fresh candidate only after the entire rebuild validates. Source is an offline copy.
pub fn upgrade_v9_to_v10_candidate(source: Option<&Path>, destination: &Path) -> Result<()> {
    upgrade_registered(source, destination, None)
}
pub(in crate::matter::v10) fn upgrade_registered(
    source: Option<&Path>,
    destination: &Path,
    registrations: Option<&[importer::Registration]>,
) -> Result<()> {
    let dir = tempfile::tempdir_in(destination.parent().ok_or(Error::Invalid)?)?;
    let old = dir.path().join(MATTER_DATABASE);
    if let Some(path) = source {
        let db = Connection::open_with_flags(
            path.parent()
                .ok_or(Error::Invalid)?
                .canonicalize()?
                .join(path.file_name().ok_or(Error::Invalid)?),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.execute_batch(
            "PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF",
        )?;
        let v: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if !(1..=9).contains(&v) {
            return Err(Error::Version(v));
        }
        integrity(&db)?;
        std::fs::create_dir_all(old.parent().ok_or(Error::Invalid)?)?;
        db.backup("main", &old, None)?;
    }
    let legacy = MatterStore::new(dir.path())
        .connect(true)
        .map_err(|_| Error::Corrupt)?
        .ok_or(Error::Corrupt)?;
    integrity(&legacy)?;
    let checksum = baseline()?;
    if signature(&legacy)? != checksum {
        return Err(Error::Corrupt);
    }
    drop(legacy);
    let file = tempfile::NamedTempFile::new_in(dir.path())?;
    {
        let mut db = open(file.path(), true)?;
        db.create_scalar_function(
            "sha256",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| Ok(hash(ctx.get::<String>(0)?.as_bytes())),
        )?;
        db.execute(
            "ATTACH DATABASE ? AS legacy",
            [old.canonicalize()?.to_str().ok_or(Error::Invalid)?],
        )?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.query_row("PRAGMA legacy.user_version", [], |r| r.get::<_, i64>(0))? != 9 {
            return Err(Error::Corrupt);
        }
        tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
        schema(&tx)?;
        // Reject unfamiliar effects even if settled. Never relabel them as a legacy wake.
        if let Some(kind) = tx
            .query_row(
                "SELECT kind FROM legacy.matter_outbox WHERE kind NOT IN
             ('wake','wake_matter_thread','dispatch_run','stop_run','emit_decision_gate',
              'emit_delivery_light_card','emit_run_failure_receipt','memory_delivery_candidate')
             AND kind NOT GLOB 'emit_candidate_review_receipt:?*' ORDER BY id LIMIT 1",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return Err(Error::UnknownOutboxKind(kind));
        }
        bindings::prepare(&tx, registrations)?;
        tx.execute_batch(include_str!("import.sql"))?;
        for name in [
            "matter_numbers",
            "matter_session_owners",
            "matter_activities",
            "matter_idempotency",
            "matter_memory_refs",
            "matter_memory_erasures",
            "matter_events",
            "matter_artifacts",
            "matter_run_leases",
            "matter_activity_admissions",
            "control_operations",
            "event_waits",
            "wait_deliveries",
            "bot_wait_outbox",
            "managed_worktrees",
            "worktree_refs",
            "worker_fences",
            "decision_gates",
            "matter_orphan_epochs",
            "matter_successors",
            "matter_dispatch_slots",
            "matter_delivery_candidates",
        ] {
            tx.execute_batch(&format!(
                "INSERT INTO main.{name} SELECT * FROM legacy.{name}"
            ))?;
        }
        tx.execute_batch(include_str!("runs.sql"))?;
        tx.execute(
            "INSERT INTO schema_migrations VALUES(10,?,round(unixepoch('subsec')*1000))",
            [migration_checksum(&checksum, &signature(&tx)?)],
        )?;
        tx.execute_batch("PRAGMA main.user_version=10")?;
        validate_full(&tx)?;
        tx.commit()?;
        if db.query_row("PRAGMA main.wal_checkpoint(TRUNCATE)", [], |r| {
            r.get::<_, i64>(0)
        })? != 0
        {
            return Err(Error::Conflict);
        }
    }
    file.as_file().sync_all()?;
    file.persist_noclobber(destination).map_err(|e| e.error)?;
    crate::platform::sync_dir(destination.parent().ok_or(Error::Invalid)?)?;
    Ok(())
}
