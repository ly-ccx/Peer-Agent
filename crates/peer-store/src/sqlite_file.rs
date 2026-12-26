//! Shared local SQLite file admission. Never creates or repairs a database.
pub(crate) mod read_pool;
use rusqlite::{Connection, OpenFlags, config::DbConfig, limits::Limit};
use std::{
    collections::HashMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, UNIX_EPOCH},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    main_len: u64,
    main_mtime_ns: u128,
    wal_len: u64,
    wal_mtime_ns: u128,
}

#[cfg(test)]
fn quick_check_counts() -> &'static Mutex<HashMap<(u64, u64), u64>> {
    static COUNTS: OnceLock<Mutex<HashMap<(u64, u64), u64>>> = OnceLock::new();
    COUNTS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
pub(crate) fn quick_check_runs_for(path: &Path) -> u64 {
    let Some(key) = database_identity(path) else {
        return 0;
    };
    quick_check_counts()
        .lock()
        .ok()
        .and_then(|map| map.get(&key).copied())
        .unwrap_or(0)
}

#[cfg(test)]
pub(crate) fn clear_quick_check_cache_for_test(path: &Path) {
    if let Some(key) = database_identity(path)
        && let Ok(mut cache) = quick_check_cache().lock()
    {
        cache.remove(&key);
    }
}

fn quick_check_cache() -> &'static Mutex<HashMap<(u64, u64), FileStamp>> {
    static CACHE: OnceLock<Mutex<HashMap<(u64, u64), FileStamp>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_busy_error(err: &rusqlite::Error) -> bool {
    matches!(
        err.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

pub(crate) fn main_file_stamp(path: &Path) -> Option<(u64, u128)> {
    meta_len_mtime(path)
}

fn meta_len_mtime(path: &Path) -> Option<(u64, u128)> {
    let meta = fs::symlink_metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), mtime))
}

fn sqlite_file_stamp(path: &Path) -> Option<FileStamp> {
    let (main_len, main_mtime_ns) = meta_len_mtime(path)?;
    let mut wal_os = path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let (wal_len, wal_mtime_ns) = meta_len_mtime(Path::new(&wal_os)).unwrap_or((0, 0));
    Some(FileStamp {
        main_len,
        main_mtime_ns,
        wal_len,
        wal_mtime_ns,
    })
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum SqliteFileError {
    Unavailable,
    Busy,
    Changed,
}

#[derive(Clone, Copy)]
pub(crate) enum SqliteReadSnapshot {
    Checkpointed,
    SharedWal,
    RebuildWalIndex,
}
pub(crate) struct SqliteFile {
    path: PathBuf,
    device: u64,
    inode: u64,
}
impl SqliteFile {
    pub fn existing(path: &Path) -> Result<Self, SqliteFileError> {
        let parent = fs::canonicalize(path.parent().ok_or(SqliteFileError::Unavailable)?)
            .map_err(|_| SqliteFileError::Unavailable)?;
        let path = parent.join(path.file_name().ok_or(SqliteFileError::Unavailable)?);
        // A WAL checkpoint can change database size and times during admission.
        // Pin the file identity and let SQLite open without following symlinks
        // and synchronize the content read with its own locks.
        let (device, inode) = database_identity(&path).ok_or(SqliteFileError::Unavailable)?;
        Ok(Self {
            path,
            device,
            inode,
        })
    }
    pub fn check_current(&self) -> Result<(), SqliteFileError> {
        if database_identity(&self.path) != Some((self.device, self.inode)) {
            return Err(SqliteFileError::Changed);
        }
        Ok(())
    }
    pub fn open(&self, write: bool, busy: Duration) -> Result<Connection, SqliteFileError> {
        let access = if write {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        self.connect(&self.path, access, busy, 1_048_576, false, false)
    }

    /// Read-only open for policy checks where unrelated WAL tables (`vault_*`)
    /// mutate frequently. Full `PRAGMA quick_check` still runs on first open
    /// and whenever the main database file stamp changes; WAL-only growth does
    /// not trigger a full-DB scan on every authority revalidation callback.
    pub fn open_policy_read(&self, busy: Duration) -> Result<Connection, SqliteFileError> {
        self.connect(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY,
            busy,
            1_048_576,
            false,
            true,
        )
    }

    /// The caller confirms the source generation before and after using this snapshot.
    /// With no active WAL, immutable mode avoids materializing SQLite sidecar files.
    /// A WAL normally uses read-only shared memory. An uninitialized index
    /// can be reconstructed by SQLite without writing the database or WAL.
    pub fn open_read_snapshot(
        &self,
        mode: SqliteReadSnapshot,
        length_limit: i32,
    ) -> Result<Connection, SqliteFileError> {
        let mut uri = sqlite_uri_path(&self.path)?;
        uri.push_str(match mode {
            SqliteReadSnapshot::Checkpointed => "?mode=ro&immutable=1",
            SqliteReadSnapshot::SharedWal => "?mode=ro&readonly_shm=1",
            SqliteReadSnapshot::RebuildWalIndex => "?mode=ro",
        });
        self.connect(
            Path::new(&uri),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
            Duration::ZERO,
            length_limit,
            true,
            false,
        )
    }

    fn connect(
        &self,
        path: &Path,
        flags: OpenFlags,
        busy: Duration,
        length_limit: i32,
        snapshot: bool,
        main_stamp_only: bool,
    ) -> Result<Connection, SqliteFileError> {
        self.check_current()?;
        let c = Connection::open_with_flags(
            path,
            flags | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|err| {
            if is_busy_error(&err) {
                SqliteFileError::Busy
            } else {
                SqliteFileError::Unavailable
            }
        })?;
        // A rejected or rolled-back connection must not checkpoint a foreign WAL.
        c.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
            .map_err(|_| SqliteFileError::Unavailable)?;
        for (limit, value) in [
            (Limit::SQLITE_LIMIT_LENGTH, length_limit),
            (Limit::SQLITE_LIMIT_SQL_LENGTH, 16_384),
            (Limit::SQLITE_LIMIT_COLUMN, 32),
        ] {
            c.set_limit(limit, value)
                .map_err(|_| SqliteFileError::Unavailable)?;
        }
        c.busy_timeout(busy)
            .map_err(|_| SqliteFileError::Unavailable)?;
        c.pragma_update(None, "cache_size", -2048).map_err(|err| {
            if is_busy_error(&err) {
                SqliteFileError::Busy
            } else {
                SqliteFileError::Unavailable
            }
        })?;
        if snapshot {
            c.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)
                .map_err(|_| SqliteFileError::Unavailable)?;
            c.execute_batch("PRAGMA temp_store=MEMORY; BEGIN DEFERRED;")
                .map_err(|err| {
                    if is_busy_error(&err) {
                        SqliteFileError::Busy
                    } else {
                        SqliteFileError::Unavailable
                    }
                })?;
        }
        let key = (self.device, self.inode);
        let stamp = sqlite_file_stamp(&self.path);
        let verified = stamp.is_some_and(|s| {
            quick_check_cache().lock().ok().is_some_and(|cache| {
                cache.get(&key).is_some_and(|cached| {
                    if main_stamp_only {
                        cached.main_len == s.main_len && cached.main_mtime_ns == s.main_mtime_ns
                    } else {
                        *cached == s
                    }
                })
            })
        });
        if !verified {
            #[cfg(test)]
            if let Ok(mut map) = quick_check_counts().lock() {
                *map.entry(key).or_insert(0) += 1;
            }
            let check: String = c
                .query_row("PRAGMA quick_check", [], |r| r.get(0))
                .map_err(|err| {
                    if is_busy_error(&err) {
                        SqliteFileError::Busy
                    } else {
                        SqliteFileError::Unavailable
                    }
                })?;
            if check != "ok" {
                if let Ok(mut cache) = quick_check_cache().lock() {
                    cache.remove(&key);
                }
                return Err(SqliteFileError::Unavailable);
            }
            if let Some(s) = stamp
                && let Ok(mut cache) = quick_check_cache().lock()
            {
                if cache.len() > 256 {
                    cache.clear();
                }
                cache.insert(key, s);
            }
        }
        self.check_current()?;
        Ok(c)
    }
}

pub(crate) fn invalidate_quick_check(path: &Path) {
    if let Some(key) = database_identity(path)
        && let Ok(mut cache) = quick_check_cache().lock()
    {
        cache.remove(&key);
    }
}

pub(crate) fn database_identity(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        Some(crate::platform::metadata_dev_ino(&meta))
    }
    #[cfg(windows)]
    {
        crate::platform::physical_file_key(path).ok()
    }
}

fn sqlite_uri_path(path: &Path) -> Result<String, SqliteFileError> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let mut uri = String::from("file:");
        for byte in path.as_os_str().as_bytes() {
            if *byte == b'/' {
                uri.push('/');
            } else {
                write!(uri, "%{byte:02X}").expect("writing to String is infallible");
            }
        }
        Ok(uri)
    }
    #[cfg(windows)]
    {
        let raw = path.to_str().ok_or(SqliteFileError::Unavailable)?;
        let stripped = raw
            .strip_prefix(r"\\?\UNC\")
            .map(|rest| format!("//{rest}"))
            .or_else(|| raw.strip_prefix(r"\\?\").map(str::to_owned))
            .unwrap_or_else(|| raw.to_owned());
        let normalized = stripped.replace('\\', "/");
        let mut uri = String::from("file:/");
        for byte in normalized.trim_start_matches('/').as_bytes() {
            if *byte == b'/' {
                uri.push('/');
            } else if byte.is_ascii_alphanumeric() || matches!(*byte, b':' | b'-' | b'_' | b'.') {
                uri.push(*byte as char);
            } else {
                write!(uri, "%{byte:02X}").expect("writing to String is infallible");
            }
        }
        Ok(uri)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_check_cache_revalidates_after_corruption() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("sample.sqlite");
        {
            let conn = Connection::open(&db_path).expect("create db");
            conn.execute_batch("CREATE TABLE items (id INTEGER PRIMARY KEY, val TEXT); INSERT INTO items VALUES (1, 'ok');")
                .expect("seed db");
        }
        // First read populates quick_check_cache; second read hits cache on unchanged stamp.
        let file1 = SqliteFile::existing(&db_path).expect("file1");
        let conn1 = file1.open(false, Duration::ZERO).expect("conn1");
        let val: String = conn1
            .query_row("SELECT val FROM items WHERE id = 1", [], |r| r.get(0))
            .expect("query1");
        assert_eq!(val, "ok");
        drop(conn1);

        let file2 = SqliteFile::existing(&db_path).expect("file2");
        let conn2 = file2.open(false, Duration::ZERO).expect("conn2 cached");
        let val2: String = conn2
            .query_row("SELECT val FROM items WHERE id = 1", [], |r| r.get(0))
            .expect("query2");
        assert_eq!(val2, "ok");
        drop(conn2);

        // Corrupt the database file in place (changing content/length) and verify cache invalidates.
        fs::write(&db_path, b"not a valid sqlite database payload at all!").expect("corrupt db");
        let file3 = SqliteFile::existing(&db_path).expect("file3");
        assert!(matches!(
            file3.open(false, Duration::ZERO),
            Err(SqliteFileError::Unavailable)
        ));
    }
}
