//! Independent, disposable projection. Only background maintenance may create a generation.
//! Every handle owns a shared lease until SQLite (including its WAL) has closed.
use crate::{StoreError, durable_jsonl as log, files, usage_ledger::monthly};
use fs2::FileExt;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    path::Path,
};
pub(crate) mod approval;
pub(crate) mod entities;
mod import;
mod pool;
pub(crate) mod tail;
mod wal;
type Result<T> = std::result::Result<T, StoreError>;
const DB: &str = "store-index.sqlite";
const BAD: StoreError = StoreError::HistoryCorrupt;
pub(super) fn sql(error: rusqlite::Error) -> StoreError {
    match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase) => BAD,
        Some(rusqlite::ErrorCode::DiskFull) => {
            crate::stderr_diagnostic(format_args!("store-index disk full"));
            StoreError::ReadFailed
        }
        _ => StoreError::ReadFailed,
    }
}
fn io(_: std::io::Error) -> StoreError {
    StoreError::ReadFailed
}
fn lease(root: &Path, exclusive: bool) -> Result<File> {
    let path = root.join(".store-index.lease");
    files::identity(&path)?;
    let mut options = File::options();
    options.read(true).write(true).create(exclusive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let f = options.open(path).map_err(io)?;
    if exclusive {
        FileExt::try_lock_exclusive(&f)
    } else {
        FileExt::try_lock_shared(&f)
    }
    .map_err(io)?;
    Ok(f)
}

/// Reset a disposable fixture root after its host has been dropped.
#[cfg(feature = "test-fixtures")]
pub fn reset_for_test(root: &Path) -> std::io::Result<()> {
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(5);
    let _guard = loop {
        // A checkout can return to the global pool while we wait for maintenance.
        pool::evict(root);
        match lease(root, true) {
            Ok(guard) => break guard,
            Err(error) if Instant::now() >= deadline => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("store-index fixture lease at {}: {error:?}", root.display()),
                ));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    pool::evict(root);
    for name in [DB, "store-index.sqlite-wal", "store-index.sqlite-shm"] {
        let path = root.join(name);
        if path.try_exists()? {
            fs::remove_file(path)?;
        }
    }
    let events = root.join("store-events/conversation");
    if events.try_exists()? {
        fs::remove_dir_all(events)?;
    }
    Ok(())
}

fn connect(path: &Path, new: bool) -> Result<Connection> {
    use rusqlite::OpenFlags as F;
    for ext in ["", "-wal", "-shm"] {
        files::identity(&path.with_file_name(format!(
            "{}{ext}",
            path.file_name().unwrap().to_string_lossy()
        )))?;
    }
    // macOS /var and /tmp are aliases. Resolve only the trusted parent,
    // keeping the final component protected by SQLITE_OPEN_NOFOLLOW.
    let absolute = path
        .parent()
        .ok_or(BAD)?
        .canonicalize()
        .map_err(io)?
        .join(path.file_name().ok_or(BAD)?);
    let db = Connection::open_with_flags(
        absolute,
        F::SQLITE_OPEN_READ_WRITE | F::SQLITE_OPEN_NO_MUTEX | F::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(sql)?;
    db.execute_batch("PRAGMA trusted_schema=OFF;")
        .map_err(sql)?;
    if !new {
        db.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )
        .map_err(sql)?;
        let exists: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='schema_meta')",
                [],
                |r| r.get(0),
            )
            .map_err(sql)?;
        if !exists {
            return Err(BAD);
        }
        let version = db
            .query_row("SELECT version FROM schema_meta WHERE id=1", [], |r| {
                r.get::<_, i64>(0)
            })
            .optional()
            .map_err(sql)?
            .ok_or(BAD)?;
        if version != 1 {
            return Err(StoreError::VersionChanged);
        }
    }
    db.execute_batch("PRAGMA busy_timeout=5000;PRAGMA journal_mode=WAL;PRAGMA synchronous=NORMAL;PRAGMA foreign_keys=ON;PRAGMA wal_autocheckpoint=0;").map_err(sql)?;
    for (key, expected) in [
        ("trusted_schema", "0"),
        ("busy_timeout", "5000"),
        ("journal_mode", "wal"),
        ("synchronous", "1"),
        ("foreign_keys", "1"),
        ("wal_autocheckpoint", "0"),
    ] {
        let matched = db
            .pragma_query_value(None, key, |r| {
                Ok(match r.get_ref(0)? {
                    rusqlite::types::ValueRef::Integer(i) => i.to_string() == expected,
                    rusqlite::types::ValueRef::Text(t) => t == expected.as_bytes(),
                    _ => false,
                })
            })
            .map_err(sql)?;
        if !matched {
            return Err(StoreError::ReadFailed);
        }
    }
    Ok(db)
}
pub(crate) struct Index(pub pool::Checkout);
fn ready(db: &Connection) -> Result<bool> {
    db.query_row("SELECT version=1 AND state='ready' AND EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND name='goals_by_id' AND tbl_name='goals_index') AND EXISTS(SELECT 1 FROM migration_markers WHERE source_kind='conversation' AND relative_path='conversations/index.jsonl' AND generation=s.generation AND complete=1) FROM schema_meta s WHERE id=1",[],|r|r.get(0)).map_err(sql)
}
pub(crate) fn open(root: &Path) -> Result<Index> {
    pool::checkout(root).map(Index)
}
fn checkpoint(db: &Connection) -> Result<()> {
    let (n, done) = db
        .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
            Ok((r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
        })
        .map_err(sql)?;
    if done < n {
        crate::stderr_diagnostic(format_args!("store-index checkpoint lag={}", n - done));
        return Err(StoreError::VersionChanged);
    }
    Ok(())
}
fn quarantine(root: &Path, stamp: i64) -> Result<()> {
    let marker = root.join(".store-index.quarantine");
    log::replace(&marker, stamp.to_string().as_bytes(), None)?;
    for ext in ["", "-wal", "-shm"] {
        let old = root.join(format!("{DB}{ext}"));
        let new = root.join(format!("{DB}{ext}.corrupt-{stamp}"));
        if files::identity(&old)?.is_some() {
            if files::identity(&new)?.is_some() {
                return Err(StoreError::VersionChanged);
            }
            fs::rename(old, new).map_err(io)?;
        }
    }
    log::sync_dir(root)?;
    fs::remove_file(marker).map_err(io)?;
    log::sync_dir(root)
}
fn check(db: &Connection) -> Result<()> {
    if db
        .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
        .map_err(sql)?
        != "ok"
    {
        return Err(BAD);
    }
    checkpoint(db)
}
pub(crate) fn needs_refresh(root: &Path) -> bool {
    open(root).and_then(|index| import::current(root, &index.0)) != Ok(true)
}

pub(crate) fn check_wal(root: &Path) {
    pool::expire();
    if files::raw_identity(&root.join("store-index.sqlite-wal"))
        .ok()
        .flatten()
        .is_some_and(|v| v.size >= 64 * 1024 * 1024)
        && let Ok(index) = open(root)
    {
        let _ = checkpoint(&index.0);
    }
}

const MIN_REBUILD_HEADROOM_BYTES: u64 = 16 * 1024 * 1024;
const REBUILD_OVERHEAD_BYTES: u64 = 4 * 1024 * 1024;
const CRITICAL_FREE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiskSpace {
    available_bytes: u64,
    total_bytes: u64,
}

impl DiskSpace {
    fn probe(root: &Path) -> Result<Self> {
        Ok(Self {
            total_bytes: fs2::total_space(root).map_err(io)?,
            available_bytes: fs2::available_space(root).map_err(io)?,
        })
    }

    fn free_ratio(&self) -> f64 {
        if self.total_bytes == 0 {
            0.0
        } else {
            self.available_bytes as f64 / self.total_bytes as f64
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RebuildReason {
    Missing,
    Corrupt,
    SchemaUnready,
    StaleSource,
    NonEssential,
}

fn can_rebuild(space: DiskSpace, db_bytes: u64, reason: RebuildReason) -> bool {
    let required_headroom = db_bytes
        .saturating_mul(2)
        .saturating_add(REBUILD_OVERHEAD_BYTES)
        .max(MIN_REBUILD_HEADROOM_BYTES);
    if space.available_bytes < required_headroom {
        return false;
    }
    match reason {
        RebuildReason::Missing | RebuildReason::Corrupt => true,
        RebuildReason::SchemaUnready | RebuildReason::StaleSource => {
            space.free_ratio() >= 0.05 || space.available_bytes >= CRITICAL_FREE_BYTES
        }
        RebuildReason::NonEssential => space.free_ratio() >= 0.15,
    }
}

pub(crate) fn maintain(root: &Path) -> Result<()> {
    maintain_with_space(root, DiskSpace::probe, false)
}

fn maintain_with_space(
    root: &Path,
    probe: impl FnOnce(&Path) -> Result<DiskSpace>,
    force_non_essential: bool,
) -> Result<()> {
    pool::evict(root);
    let _guard = lease(root, true)?;
    crate::segments::recover_home(root)?;
    let space = probe(root)?;
    let path = root.join(DB);
    let stamp = chrono::Utc::now().timestamp_millis();
    if space.free_ratio() < 0.15 {
        crate::stderr_diagnostic(format_args!(
            "store-index low disk free={:.1}%",
            space.free_ratio() * 100.0
        ))
    }
    if let Some(bytes) = files::read(&root.join(".store-index.quarantine"), 32)? {
        quarantine(
            root,
            std::str::from_utf8(&bytes)
                .map_err(|_| BAD)?
                .parse()
                .map_err(|_| BAD)?,
        )?;
    }
    use RebuildReason::*;
    let (reason, db_bytes, existing) = match files::identity(&path)? {
        None => (Missing, 0, None),
        Some(version) if version.size == 0 => (Corrupt, 0, None),
        Some(version) => {
            let status = wal::verify(root)
                .and_then(|_| connect(&path, false))
                .and_then(|db| {
                    if space.free_ratio() < 0.05 {
                        db.execute_batch("PRAGMA cache_size=-256;PRAGMA shrink_memory;")
                            .map_err(sql)?;
                    }
                    check(&db)?;
                    Ok((ready(&db)?, db))
                });
            match status {
                Ok((true, mut db)) => {
                    let reason = if !import::refresh(root, &mut db)? {
                        StaleSource
                    } else if force_non_essential {
                        NonEssential
                    } else {
                        return Ok(());
                    };
                    (reason, version.size, Some(db))
                }
                Ok((false, db)) => (SchemaUnready, version.size, Some(db)),
                Err(BAD) => (Corrupt, version.size, None),
                Err(e) => return Err(e),
            }
        }
    };
    // Keep the corrupt file's size available for the next attempt if admission fails.
    if !can_rebuild(space, db_bytes, reason) {
        return Err(StoreError::ReadFailed);
    }
    if reason == Corrupt {
        quarantine(root, stamp)?;
    }
    if let Some(db) = existing {
        db.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            false,
        )
        .map_err(sql)?;
        db.close().map_err(|(_, e)| sql(e))?;
    }
    let temp = tempfile::Builder::new()
        .prefix(".store-index-")
        .tempfile_in(root)
        .map_err(io)?
        .into_temp_path();
    let mut db = connect(&temp, true)?;
    db.execute_batch(include_str!("store_index/schema.sql"))
        .map_err(sql)?;
    db.execute("UPDATE schema_meta SET generation=?", [stamp])
        .map_err(sql)?;
    import::build(root, &mut db, stamp)?;
    check(&db)?;
    db.close().map_err(|(_, e)| sql(e))?;
    if files::raw_identity(&root.join("store-index.sqlite-wal"))?.is_some()
        || files::raw_identity(&root.join("store-index.sqlite-shm"))?.is_some()
    {
        return Err(StoreError::VersionChanged);
    }
    temp.persist(path).map_err(|_| StoreError::ReadFailed)?;
    log::sync_dir(root)
}
pub(crate) fn matches(
    db: &Connection,
    rel: &str,
    version: &Option<files::FileIdentity>,
) -> Result<bool> {
    db.query_row("SELECT file_id=?2 FROM migration_markers WHERE source_kind IN ('conversation','goal','body','live','approval') AND relative_path=?1 AND complete=1 ORDER BY source_kind='live' DESC LIMIT 1",params![rel,files::fingerprint(std::slice::from_ref(version))],|r|r.get(0)).optional().map_err(sql).map(|v|v.unwrap_or(false))
}
pub(crate) fn metadata(path: &Path, id: &str) -> Option<(Vec<u8>, Option<files::FileIdentity>)> {
    let version = files::identity(path).ok()?;
    let index = open(path.parent()?.parent()?).ok()?;
    if !matches(&index.0, "conversations/index.jsonl", &version).ok()? {
        return None;
    }
    let raw: String = index
        .0
        .query_row(
            "SELECT payload FROM conversations_index WHERE conversation_id=? AND deleted=0",
            [id],
            |r| r.get(0),
        )
        .ok()?;
    if files::identity(path).ok()? != version {
        return None;
    }
    Some((raw.into_bytes(), version))
}

// Keep a distinct live watermark. The original snapshot digest remains auditable.
fn advance(
    db: &Connection,
    rel: &str,
    version: Option<files::FileIdentity>,
    n: u64,
    line: &[u8],
) -> Result<()> {
    let end = version.as_ref().ok_or(BAD)?.size;
    if rel != "conversations/index.jsonl" && rel.starts_with("conversations/") {
        physical(db, rel, version.as_ref().ok_or(BAD)?)?;
    }
    db.execute("INSERT OR REPLACE INTO migration_markers SELECT 'live',?,?,generation,?,?,?,1 FROM schema_meta",params![rel,files::fingerprint(&[version]),end,n,format!("{:x}",Sha256::digest(line))]).map_err(sql)?;
    Ok(())
}
pub(crate) fn published(
    records: &crate::conversation_records::ConversationRecords<'_>,
    meta: &Value,
    encoded: &[u8],
    row: &Value,
    line: &[u8],
) -> Result<()> {
    let root = records.index.parent().and_then(Path::parent).ok_or(BAD)?;
    let mut db = open(root)?;

    let tx =
        db.0.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(sql)?;
    let id = records.id;
    let rel = format!("conversations/{id}.jsonl");
    let seq = meta["messageCount"].as_u64().ok_or(BAD)?;
    if entities::head(&records.index)?.is_none()
        && matches(&tx, "conversations/index.jsonl", &records.row.version)?
    {
        let payload =
            std::str::from_utf8(encoded.strip_suffix(b"\n").unwrap_or(encoded)).map_err(|_| BAD)?;
        // The legacy snapshot is revision zero even if maintenance finished
        // between selecting the snapshot writer and projecting its result.
        // Only a durable entity commit can advance the replay sequence.
        if tx.execute("UPDATE conversations_index SET payload=?,updated_at=?,active=? WHERE conversation_id=? AND revision=0",params![payload,import::timestamp(meta),meta["status"]=="active",id]).map_err(sql)?==1{
            advance(&tx,"conversations/index.jsonl",files::identity(&records.index)?,1,encoded)?;
        }
    }
    if records.marker.is_none() && (seq == 1 || matches(&tx, &rel, &records.body_version)?) {
        let previous = records.body_version.as_ref().map_or(0, |v| v.size);
        let version = files::identity(&records.body)?;
        if version
            .as_ref()
            .is_some_and(|v| v.size == previous + line.len() as u64)
        {
            if seq == 1 {
                tx.execute("INSERT OR IGNORE INTO conversation_segments SELECT ?,0,?,0,0,0,generation FROM schema_meta",params![id,rel]).map_err(sql)?;
            }
            let layout = crate::segments::layout(&records.body)?;
            let (segment, base, rows) = if let Some(layout) = layout {
                let seal = layout.seals.last().ok_or(BAD)?;
                if previous == seal.end {
                    tail::rotate(&tx, id, seal)?;
                }
                (seal.number, seal.end, seal.messages)
            } else {
                (0, 0, 0)
            };
            let offset = previous.checked_sub(base).ok_or(BAD)?;
            let count = seq.checked_sub(rows).filter(|c| *c > 0).ok_or(BAD)?;
            if tx.execute("UPDATE conversation_segments SET committed_bytes=?,message_count=? WHERE conversation_id=? AND segment=? AND message_count=? AND committed_bytes=?",params![offset+line.len() as u64,count,id,segment,count-1,offset]).map_err(sql)?==1{
                tail::insert(&tx,id,seq,segment,offset,line,row)?;
                advance(&tx,&rel,version,seq,line)?;
            }
        }
    }
    tx.commit().map_err(sql)
}

#[cfg(test)]
pub(crate) mod tests;

pub(crate) fn goal(path: &Path, plan: &str) -> Option<Value> {
    let root = path.parent()?.parent()?;
    let index = open(root).ok()?;
    let before = files::identity(path).ok()?;
    if !matches(&index.0, "goal-plans/index.jsonl", &before).ok()? {
        return None;
    }
    let payload: String = index
        .0
        .query_row(
            "SELECT payload FROM goals_index WHERE goal_id=? AND status<>'__deleted__' LIMIT 1",
            [plan],
            |r| r.get(0),
        )
        .ok()?;
    let row = peer_protocol::decode_json_bounded(payload.as_bytes(), log::RECORD_LIMITS)
        .ok()?
        .value;
    if row["planId"] != plan || files::identity(path).ok()? != before {
        return None;
    }
    Some(row)
}

fn physical(db: &Connection, rel: &str, version: &files::FileIdentity) -> Result<()> {
    db.execute("INSERT OR REPLACE INTO migration_markers SELECT 'body_identity',?,?,generation,?,0,?,1 FROM schema_meta",params![rel,format!("{}:{}",version.dev,version.ino),version.size,format!("{:x}",Sha256::digest([]))]).map_err(sql)?;
    Ok(())
}

/// Preserve baseline insertion order for callers that apply their own stable
/// sort. A changed fact watermark discards the entire view, including totals.
pub(crate) fn conversations(path: &Path) -> Option<Vec<Value>> {
    let before = files::identity(path).ok()?;
    let index = open(path.parent()?.parent()?).ok()?;
    if !matches(&index.0, "conversations/index.jsonl", &before).ok()? {
        return None;
    }
    let mut stmt = index
        .0
        .prepare(
            "SELECT c.conversation_id,c.payload,t.runtime_turn_count,t.lifetime_usage
         FROM conversations_index c LEFT JOIN conversation_usage_totals t
         ON t.conversation_id=c.conversation_id WHERE c.deleted=0 ORDER BY c.rowid",
        )
        .ok()?;
    let mut cursor = stmt.query([]).ok()?;
    let mut result = Vec::new();
    while let Some(row) = cursor.next().ok()? {
        let payload = row.get_ref(1).ok()?.as_str().ok()?;
        let mut meta = peer_protocol::decode_json_bounded(payload.as_bytes(), log::RECORD_LIMITS)
            .ok()?
            .value;
        if meta["id"].as_str()? != row.get_ref(0).ok()?.as_str().ok()? {
            return None;
        }
        if let Some(n) = row.get::<_, Option<u64>>(2).ok()? {
            meta["runtimeTurnCount"] = Value::from(n);
            meta["lifetimeUsage"] =
                serde_json::from_str(row.get_ref(3).ok()?.as_str().ok()?).ok()?;
        }
        result.push(meta);
    }
    (files::identity(path).ok()? == before).then_some(result)
}
