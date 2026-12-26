//! Participating connections hold the shared version guard until SQLite closes.
mod reimport;
use super::{
    importer::{file_digest, publish},
    *,
};
use std::fs::{self, File};
#[derive(Clone, Copy, Debug, PartialEq, Serialize, serde::Deserialize)]
pub enum Phase {
    Prepared,
    Installed,
    Restored,
    Frozen,
}
#[derive(Serialize, serde::Deserialize)]
pub struct CutoverManifest {
    pub source: String,
    pub target: String,
    pub timestamp_ms: i64,
    pub phase: Phase,
}
pub enum EffectAudit {
    ProvenEmpty,
    ChangedOrUnknown,
}
pub struct Cutover {
    root: PathBuf,
    _guard: File,
}
fn lock(root: &Path) -> Result<File> {
    Ok(File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("version.guard"))?)
}
pub fn writer_guard(root: &Path) -> Result<File> {
    shared_guard(root, lock(root)?)
}
pub(in crate::matter::v10) fn reader_guard(root: &Path) -> Result<File> {
    shared_guard(
        root,
        crate::platform::open_readonly_nofollow(&root.join("version.guard"))?,
    )
}
fn shared_guard(root: &Path, f: File) -> Result<File> {
    fs2::FileExt::try_lock_shared(&f)?;
    if root.join(reimport::INTENT).try_exists()? {
        return Err(Error::Fenced);
    }
    Ok(f)
}
pub(in crate::matter::v10) fn clean(path: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        if Path::new(&name).try_exists()? {
            return Err(Error::Conflict);
        }
    }
    Ok(())
}
fn checkpoint(path: &Path, v10: bool) -> Result<()> {
    let db = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    if db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        r.get::<_, i64>(0)
    })? != 0
    {
        return Err(Error::Conflict);
    }
    if v10 {
        upgrade::validate_full(&db)?;
        if db
            .prepare("SELECT 1 FROM data_migration_markers WHERE state='copying'")?
            .exists([])?
        {
            return Err(Error::Conflict);
        }
    } else {
        if !(1..=9).contains(&db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?) {
            return Err(Error::Conflict);
        }
        upgrade::integrity(&db)?;
    }
    db.close().map_err(|(_, e)| Error::Sql(e))?;
    clean(path)?;
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?
        .sync_all()?;
    Ok(())
}
const MANIFEST: &str = "cutover-manifest.json";
impl Cutover {
    pub fn acquire(root: &Path) -> Result<Self> {
        let guard = lock(root)?;
        fs2::FileExt::try_lock_exclusive(&guard)?;
        Ok(Self {
            root: root.canonicalize()?,
            _guard: guard,
        })
    }
    /// Release the initialization lock explicitly before opening the shared
    /// writer. A concurrent fork may briefly hold a duplicate until exec.
    pub(in crate::matter::v10) fn finish_initialization(self) -> Result<()> {
        fs2::FileExt::unlock(&self._guard)?;
        Ok(())
    }
    fn live(&self) -> PathBuf {
        self.root.join("matters.sqlite")
    }
    fn candidate(&self) -> PathBuf {
        self.root.join("candidate.sqlite")
    }
    fn backup(&self) -> PathBuf {
        self.root.join("v9.backup")
    }
    fn manifest(&self) -> Result<CutoverManifest> {
        Ok(serde_json::from_slice(&fs::read(
            self.root.join(MANIFEST),
        )?)?)
    }
    fn save(&self, m: &CutoverManifest) -> Result<()> {
        publish(&self.root, MANIFEST, &serde_json::to_vec(m)?)
    }
    pub(in crate::matter::v10) fn prepare(&self, now: i64) -> Result<()> {
        if self.root.join(MANIFEST).try_exists()? {
            return Err(Error::Conflict);
        }
        checkpoint(&self.live(), false)?;
        checkpoint(&self.candidate(), true)?;
        // Recheck the exact online-backup image under the exclusive guard. A
        // committed change in any v9 domain invalidates the prebuilt candidate.
        let source = file_digest(&self.live())?;
        let archive = self.root.join("legacy_archive");
        let expected: Option<String> =
            serde_json::from_slice(&fs::read(archive.join("database.json"))?)?;
        let expected = expected.ok_or(Error::Conflict)?;
        let current = tempfile::NamedTempFile::new_in(&self.root)?;
        let db = Connection::open_with_flags(
            self.live(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.backup("main", current.path(), None)?;
        drop(db);
        if file_digest(current.path())? != expected
            || file_digest(&archive.join(&expected))? != expected
        {
            return Err(Error::DigestConflict);
        }
        checkpoint(&self.live(), false)?;
        // The candidate is still private. Only verified workspaces can be promoted.
        // The migration owner has no lease. The host must fence its own first command.
        {
            let mut db = upgrade::connect(&self.candidate())?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute("UPDATE workspace_writer AS w SET mode=CASE WHEN
                EXISTS (SELECT 1 FROM data_migration_markers WHERE workspace_id=w.workspace_id AND migration=10)
                AND NOT EXISTS (SELECT 1 FROM data_migration_markers WHERE workspace_id=w.workspace_id
                    AND (state NOT IN ('verified','active') OR cursor_json!='\"done\"'))
                THEN 'active' ELSE 'paused' END", [])?;
            tx.execute("UPDATE data_migration_markers SET state='active',revision=revision+1,updated_at=?
              WHERE state='verified' AND workspace_id IN (SELECT workspace_id FROM workspace_writer WHERE mode='active')", [now])?;
            tx.commit()?;
        }
        checkpoint(&self.candidate(), true)?;
        clean(&self.live())?;
        if file_digest(&self.live())? != source {
            return Err(Error::DigestConflict);
        }
        if !self.backup().try_exists()? {
            let mut tmp = tempfile::NamedTempFile::new_in(&self.root)?;
            std::io::copy(&mut File::open(self.live())?, &mut tmp)?;
            #[cfg(unix)]
            {
                let mut perms = tmp.as_file().metadata()?.permissions();
                perms.set_readonly(true);
                tmp.as_file().set_permissions(perms)?;
                tmp.as_file().sync_all()?;
                tmp.persist_noclobber(self.backup()).map_err(|e| e.error)?;
            }
            #[cfg(not(unix))]
            {
                tmp.as_file().sync_all()?;
                let persisted = tmp.persist_noclobber(self.backup()).map_err(|e| e.error)?;
                persisted.sync_all()?;
                let mut perms = persisted.metadata()?.permissions();
                perms.set_readonly(true);
                persisted.set_permissions(perms)?;
            }
        }
        if file_digest(&self.backup())? != source {
            return Err(Error::DigestConflict);
        }
        self.save(&CutoverManifest {
            source,
            target: file_digest(&self.candidate())?,
            timestamp_ms: now,
            phase: Phase::Prepared,
        })
    }
    pub fn recover(&self) -> Result<Phase> {
        let mut m = self.manifest()?;
        clean(&self.live())?;
        let digest = file_digest(&self.live())?;
        if file_digest(&self.backup())? != m.source {
            return Err(Error::DigestConflict);
        }
        checkpoint(&self.live(), digest == m.target)?;
        match (digest == m.source, digest == m.target, m.phase) {
            (true, _, Phase::Prepared | Phase::Restored) => (),
            (true, _, Phase::Installed) => m.phase = Phase::Restored,
            (_, true, Phase::Prepared | Phase::Installed) => m.phase = Phase::Installed,
            (_, _, Phase::Frozen) => (),
            _ => return Err(Error::DigestConflict),
        }
        self.save(&m)?;
        Ok(m.phase)
    }
    pub(in crate::matter::v10) fn install(&self) -> Result<Phase> {
        if self.recover()? != Phase::Prepared {
            return Err(Error::Conflict);
        }
        clean(&self.candidate())?;
        if file_digest(&self.candidate())? != self.manifest()?.target {
            return Err(Error::DigestConflict);
        }
        // A pre-guard CLI may have opened the source since prepare.
        checkpoint(&self.live(), false)?;
        if file_digest(&self.live())? != self.manifest()?.source {
            return Err(Error::DigestConflict);
        }
        clean(&self.live())?;
        fs::rename(self.candidate(), self.live())?;
        crate::platform::sync_dir(&self.root)?;
        self.recover()
    }
    pub fn rollback(&self, audit: EffectAudit) -> Result<Phase> {
        if crate::matter::erasure::archive_blocked(&self.root) {
            return Err(Error::Fenced);
        }
        let mut m = self.manifest()?;
        if m.phase == Phase::Prepared && self.recover()? == Phase::Prepared {
            clean(&self.candidate())?;
            if self.candidate().try_exists()? {
                fs::remove_file(self.candidate())?;
            }
            m.phase = Phase::Restored;
            self.save(&m)?;
            return Ok(m.phase);
        }
        if !matches!(m.phase, Phase::Installed | Phase::Prepared) {
            return Err(Error::Conflict);
        }
        checkpoint(&self.live(), true)?;
        if !matches!(audit, EffectAudit::ProvenEmpty) || file_digest(&self.live())? != m.target {
            let db = upgrade::connect(&self.live())?;
            db.execute(
                "UPDATE workspace_writer SET mode='paused',generation=generation+1",
                [],
            )?;
            drop(db);
            m.phase = Phase::Frozen;
            self.save(&m)?;
            return Ok(m.phase);
        }
        if file_digest(&self.backup())? != m.source {
            return Err(Error::DigestConflict);
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&self.root)?;
        std::io::copy(&mut File::open(self.backup())?, &mut tmp)?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.live()).map_err(|e| e.error)?;
        crate::platform::sync_dir(&self.root)?;
        m.phase = Phase::Restored;
        self.save(&m)?;
        Ok(m.phase)
    }
}

pub fn lock_daemon_lifetime(data_home: &Path) -> std::io::Result<File> {
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(data_home.join(".core-daemon.lock"))?;
    fs2::FileExt::try_lock_exclusive(&lock).map_err(|err| {
        if err.raw_os_error() == fs2::lock_contended_error().raw_os_error() {
            std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "peer core daemon is already running",
            )
        } else {
            err
        }
    })?;
    Ok(lock)
}

// Always go through the SQLite VFS for a database-sized file. Closing a raw
// descriptor here can release another connection's process-wide POSIX locks.
// Shared WAL readers must see committed frames during a partial checkpoint.
// Only a detached image without a shared WAL index uses a sidecar-free
// checkpointed header. The guarded connection rechecks version and schema.
#[cfg(test)]
pub(in crate::matter::v10) fn require_live_header(path: &Path) -> Result<()> {
    super::require_live_header(path)
}

pub(in crate::matter::v10) fn require_live_header_locked(
    path: &Path,
    has_active_writer: bool,
    wait_until: Option<std::time::Instant>,
) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(Error::Invalid);
    }
    if meta.len() < 512 {
        // No SQLite database can fit in less than one minimum-size page.
        // Diagnose truncated legacy headers without ever admitting them.
        use std::io::Read;
        let mut header = [0u8; 64];
        File::open(path)?.read_exact(&mut header)?;
        if &header[..16] == b"SQLite format 3\0" {
            let version =
                i32::from_be_bytes(header[60..64].try_into().map_err(|_| Error::Corrupt)?);
            if (0..=9).contains(&version) {
                return Err(Error::Version(version.into()));
            }
        }
        return Err(Error::Corrupt);
    }
    let sidecar = |suffix: &str| -> Result<bool> {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match crate::platform::probe_sqlite_sidecar(Path::new(&file))? {
            Some(meta) if meta.is_file() => Ok(true),
            Some(_) => Err(Error::Invalid),
            None => Ok(false),
        }
    };
    let is_transient = |err: &Error| {
        matches!(
            err,
            Error::Sql(rusqlite::Error::SqliteFailure(inner, _))
                if matches!(
                    inner.code,
                    rusqlite::ErrorCode::DatabaseBusy
                        | rusqlite::ErrorCode::DatabaseLocked
                        | rusqlite::ErrorCode::CannotOpen
                        | rusqlite::ErrorCode::ReadOnly
                        | rusqlite::ErrorCode::FileLockingProtocolFailed
                ) || matches!(
                    inner.extended_code,
                    rusqlite::ffi::SQLITE_IOERR_READ
                        | rusqlite::ffi::SQLITE_IOERR_SHORT_READ
                        | rusqlite::ffi::SQLITE_IOERR_FSTAT
                        | rusqlite::ffi::SQLITE_IOERR_UNLOCK
                        | rusqlite::ffi::SQLITE_IOERR_RDLOCK
                        | rusqlite::ffi::SQLITE_IOERR_ACCESS
                        | rusqlite::ffi::SQLITE_IOERR_LOCK
                        | rusqlite::ffi::SQLITE_IOERR_CHECKRESERVEDLOCK
                        | rusqlite::ffi::SQLITE_IOERR_SHMOPEN
                        | rusqlite::ffi::SQLITE_IOERR_SHMSIZE
                        | rusqlite::ffi::SQLITE_IOERR_SHMLOCK
                        | rusqlite::ffi::SQLITE_IOERR_SHMMAP
                )
        )
    };
    use rusqlite::OpenFlags as Flags;
    let mut attempt = 0;
    let mut readonly_shm_fallback = false;
    loop {
        let has_wal = sidecar("-wal")?;
        let has_shm = sidecar("-shm")?;
        let shared = has_wal && has_shm;
        let used_immutable = !shared;
        let mut uri = url::Url::from_file_path(path).map_err(|_| Error::Invalid)?;
        uri.set_query(Some(
            if shared && (!has_active_writer || readonly_shm_fallback) {
                // Use `readonly_shm=1` when no in-process connection owns the DB (so
                // offline/legacy `-shm` bytes are never mutated) or on OS permission
                // fallback. `path_gate` closes this connection before releasing
                // `open_lock`, preventing `unixShmMap` from poisoning RW opens.
                "mode=ro&readonly_shm=1"
            } else if shared {
                // While an in-process connection owns the DB, omit `readonly_shm=1`
                // so SQLite cannot cache `isReadonly=1` in process-wide `unixShmMap`
                // and poison concurrent RW connections with SQLITE_READONLY (8).
                "mode=ro"
            } else {
                // Never publish `-shm` for a checkpointed DB or detached offline WAL.
                "mode=ro&immutable=1"
            },
        ));
        let check = Connection::open_with_flags(
            uri.as_str(),
            Flags::SQLITE_OPEN_READ_ONLY | Flags::SQLITE_OPEN_URI | Flags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(Error::from)
        .and_then(|db| {
            db.set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                true,
            )?;
            db.busy_timeout(
                wait_until
                    .map(|d| d.saturating_duration_since(std::time::Instant::now()))
                    .unwrap_or(std::time::Duration::from_secs(5)),
            )?;
            version(&db)
        });
        match check {
            Ok(()) => return Ok(()),
            Err(Error::Sql(rusqlite::Error::SqliteFailure(inner, _)))
                if shared
                    && has_active_writer
                    && !readonly_shm_fallback
                    && matches!(
                        inner.code,
                        rusqlite::ErrorCode::ReadOnly | rusqlite::ErrorCode::CannotOpen
                    ) =>
            {
                readonly_shm_fallback = true;
            }
            Err(err)
                if attempt < 40
                    && (is_transient(&err)
                        || (used_immutable
                            && matches!(
                                err,
                                Error::Version(0)
                                    | Error::Sql(rusqlite::Error::SqliteFailure(
                                        rusqlite::ffi::Error {
                                            code: rusqlite::ErrorCode::DatabaseCorrupt,
                                            ..
                                        },
                                        _
                                    ))
                            )
                            && (sidecar("-wal")? || sidecar("-shm")?))) =>
            {
                attempt += 1;
                let wait_ms = (5u64.saturating_add(attempt as u64)).min(25);
                let wait = std::time::Duration::from_millis(wait_ms);
                if wait_until
                    .is_some_and(|d| d.saturating_duration_since(std::time::Instant::now()) <= wait)
                {
                    return Err(super::read_timeout());
                }
                std::thread::sleep(wait);
            }
            Err(err) => return Err(err),
        }
    }
}

/// Local installer attestation. The installer must keep legacy launchers
/// disabled through the return of migrate. Never deserialize from an RPC.
pub struct OfflineIsolation {
    home: PathBuf,
    _lifetime: File,
    cutover: Cutover,
}
impl OfflineIsolation {
    pub fn acquire(
        home: &Path,
        daemon_stopped: bool,
        cli_stopped: bool,
        launchers_isolated: bool,
    ) -> Result<Self> {
        if !(daemon_stopped && cli_stopped && launchers_isolated) {
            return Err(Error::Fenced);
        }
        let home = home.canonicalize()?;
        let lifetime = lock_daemon_lifetime(&home)?;
        let path = crate::matter::MatterStore::new(&home)
            .admitted_path()
            .map_err(|_| Error::Invalid)?;
        let cutover = Cutover::acquire(path.parent().ok_or(Error::Invalid)?)?;
        Ok(Self {
            home,
            _lifetime: lifetime,
            cutover,
        })
    }

    pub fn migration_database(&self) -> PathBuf {
        self.cutover.live()
    }
    pub fn legacy_journal_source(&self) -> Result<Connection> {
        let path = self.cutover.live();
        checkpoint(&path, false)?;
        Ok(Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)
    }
    pub fn migrate(&self, src: &importer::SnapshotSource, now: i64) -> Result<Phase> {
        self.migrate_with_resources(src, now, &[])
    }
    pub fn migrate_with_resources(
        &self,
        src: &importer::SnapshotSource,
        now: i64,
        proofs: &[super::LegacyResource],
    ) -> Result<Phase> {
        let c = &self.cutover;
        if src
            .database
            .as_ref()
            .ok_or(Error::Invalid)?
            .canonicalize()?
            != c.live()
        {
            return Err(Error::Invalid);
        }
        if c.root.join(MANIFEST).try_exists()? {
            return match c.recover()? {
                Phase::Prepared => c.install(),
                Phase::Installed => Ok(Phase::Installed),
                _ => Err(Error::Conflict),
            };
        }
        checkpoint(&c.live(), false)?;
        let original = file_digest(&c.live())?;
        let opt = importer::ImportOptions {
            max_segment_messages: 1024,
            batch_budget: None,
            now_ms: now,
        };
        if !importer::import_guarded(src, &c.root, &opt, c._guard.try_clone()?)?.complete {
            return Err(Error::Conflict);
        }
        {
            let mut kernel =
                MatterKernelV10::open_guarded(&c.root, &c.candidate(), c._guard.try_clone()?)?;
            kernel.import_resources(proofs)?;
            kernel.verify_and_mark(src, now)?;
        }
        checkpoint(&c.live(), false)?;
        if file_digest(&c.live())? != original {
            return Err(Error::DigestConflict);
        }
        // Freeze the catalog and database image too, not just the JSONL blobs.
        for entry in fs::read_dir(c.root.join("legacy_archive"))? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                return Err(Error::Invalid);
            }
            let path = entry.path();
            let mut perms = fs::metadata(&path)?.permissions();
            if !perms.readonly() {
                let file = fs::OpenOptions::new().read(true).write(true).open(&path)?;
                file.sync_all()?;
                perms.set_readonly(true);
                file.set_permissions(perms)?;
            }
        }
        c.prepare(now)?;
        c.install()
    }
}

impl OfflineIsolation {
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Retain both locks while the installer binds the migrated registrations.
    pub fn installed_kernel(&self) -> Result<MatterKernelV10> {
        let c = &self.cutover;
        if c.manifest()?.phase != Phase::Installed {
            return Err(Error::Conflict);
        }
        MatterKernelV10::open_guarded(&c.root, &c.live(), c._guard.try_clone()?)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineSummary {
    pub activated: Vec<String>,
    pub paused: Vec<PausedWorkspace>,
    pub backup: Option<&'static str>,
    pub legacy_archive: Option<&'static str>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PausedWorkspace {
    pub workspace_id: String,
    pub reason: &'static str,
}

impl OfflineIsolation {
    /// Read-only header preflight for ordinary clients. Never create SQLite sidecars.
    pub fn requires_cutover(home: &Path) -> bool {
        crate::matter::MatterStore::new(home)
            .admitted_path()
            .is_ok_and(|p| matches!(require_live_header(&p), Err(Error::Version(0..=9))))
    }
    /// None admits only an existing legacy image. Keep both guards across the
    /// decision and migration, including recovery after atomic replacement.
    pub fn inspect(&self) -> Result<Option<OfflineSummary>> {
        let c = &self.cutover;
        if c.root.join(reimport::INTENT).try_exists()? {
            return Err(Error::Fenced);
        }
        let installed = if c.root.join(MANIFEST).try_exists()? {
            let phase = match c.manifest()?.phase {
                Phase::Prepared => c.recover()?,
                phase => phase,
            };
            match phase {
                Phase::Installed => true,
                Phase::Prepared => false,
                _ => return Err(Error::Conflict),
            }
        } else {
            if c.backup().try_exists()? {
                return Err(Error::Conflict);
            }
            false
        };
        match require_live_header(&c.live()) {
            Err(Error::Version(1..=9)) if !installed => return Ok(None),
            result => result?,
        }
        let k = if installed {
            self.installed_kernel()?
        } else {
            MatterKernelV10::open_guarded(&c.root, &c.live(), c._guard.try_clone()?)?
        };

        upgrade::validate_full(&k.db)?;
        let mut summary = OfflineSummary {
            activated: vec![],
            paused: vec![],
            backup: installed.then_some("project-runtime/v9.backup"),
            legacy_archive: installed.then_some("project-runtime/legacy_archive"),
        };
        let mut q=k.db.prepare("SELECT workspace_id,mode,EXISTS(SELECT 1 FROM legacy_map m WHERE m.workspace_id=w.workspace_id AND disposition='unknown') FROM workspace_writer w ORDER BY workspace_id")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let workspace_id = row.get(0)?;
            match row.get::<_, String>(1)?.as_str() {
                "active" => summary.activated.push(workspace_id),
                "paused" => summary.paused.push(PausedWorkspace {
                    workspace_id,
                    reason: if row.get(2)? {
                        "legacy_unknown"
                    } else {
                        "workspace_paused"
                    },
                }),
                _ => return Err(Error::Corrupt),
            }
        }
        Ok(Some(summary))
    }
}

#[cfg(test)]
mod inspection_tests {
    use super::*;
    #[test]
    fn parallel_header_and_control_receipts() -> Result<()> {
        use crate::matter::{MatterStore, control_ops::Admission};
        let tmp = tempfile::tempdir()?;
        let live = MatterKernelV10::open_live(tmp.path())?;
        let home = tmp.path();
        std::thread::scope(|scope| {
            for worker in 0..3 {
                scope.spawn(move || {
                    let store = MatterStore::new(home);
                    for n in 0..8 {
                        let id = format!("op-{worker}-{n}");
                        let admit = || {
                            store
                                .admit_control("w", "test", &id, "bus.send", None, &json!({}))
                                .unwrap()
                        };
                        let Admission::Execute(ticket) = admit() else {
                            panic!("expected new operation")
                        };
                        store
                            .settle_control(ticket, Some(&json!({"id":id})))
                            .unwrap();
                        assert!(matches!(admit(),Admission::Replay(v) if v["id"]==id));
                        MatterKernelV10::open_live(home).unwrap();
                    }
                });
            }
        });
        upgrade::integrity(&live.db)
    }
    #[test]
    fn large_wal_parallel_header_and_cold_reader() -> Result<()> {
        use crate::matter::{MATTER_DATABASE, MatterStore, control_ops::Admission};
        const CHILD: &str = "PEER_TEST_LARGE_WAL_READER";
        if let Some(home) = std::env::var_os(CHILD) {
            let home = Path::new(&home);
            for _ in 0..4 {
                let k = MatterKernelV10::open_live(home)?;
                let n: i64 = k.db.query_row(
                    "SELECT count(*) FROM data_migration_markers WHERE workspace_id='large'",
                    [],
                    |r| r.get(0),
                )?;
                assert_eq!(n, 1200);
                upgrade::integrity(&k.db)?;
            }
            return Ok(());
        }
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let k = MatterKernelV10::open_live(home)?;
        let path = home.canonicalize()?.join(MATTER_DATABASE);
        k.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA wal_autocheckpoint=1000;")?;
        let populate = |first: i64, last: i64| -> Result<()> {
            k.db.execute("WITH RECURSIVE n(i) AS (
                SELECT ?1 UNION ALL SELECT i+1 FROM n WHERE i<?2)
                INSERT INTO data_migration_markers
                SELECT 'large',10,printf('%d',i),'snapshot','{}',hex(zeroblob(2200)),'active',1,0 FROM n",
                [first, last])?;
            Ok(())
        };
        populate(1, 450)?;
        let reader = Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        reader.execute_batch("BEGIN; SELECT count(*) FROM data_migration_markers;")?;
        populate(451, 1200)?;
        let (frames, done): (i64, i64) =
            k.db.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                Ok((r.get(1)?, r.get(2)?))
            })?;
        assert!(frames > 1000 && done > 0 && done < frames);
        assert!(fs::metadata(path.with_extension("sqlite-wal"))?.len() > 4_200_000);
        let child = std::process::Command::new(std::env::current_exe()?)
            .arg("--exact")
            .arg(
                concat!(
                    module_path!(),
                    "::large_wal_parallel_header_and_cold_reader"
                )
                .strip_prefix("peer_store::")
                .unwrap(),
            )
            .env(CHILD, home)
            .stdout(std::process::Stdio::piped())
            .spawn()?;
        let store = MatterStore::new(home);
        for n in 0..6 {
            let id = format!("wal-{n}");
            let Admission::Execute(ticket) = store
                .admit_control("w", "test", &id, "bus.send", None, &json!({}))
                .unwrap()
            else {
                panic!("expected new operation")
            };
            store
                .settle_control(ticket, Some(&json!({"id":id})))
                .unwrap();
            upgrade::integrity(&MatterKernelV10::open_live(home)?.db)?;
        }
        let output = child.wait_with_output()?;
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        // A version change committed only in WAL must also fence new readers.
        // Reading the checkpointed header alone would still admit version 10.
        k.db.pragma_update(None, "user_version", 9)?;
        assert!(matches!(require_live_header(&path), Err(Error::Version(9))));
        reader.execute_batch("ROLLBACK")?;
        upgrade::integrity(&k.db)
    }

    #[test]
    fn legacy_headers_never_publish_sidecars() -> Result<()> {
        use crate::matter::MATTER_DATABASE;
        for v in 0..=9 {
            let tmp = tempfile::tempdir()?;
            let home = tmp.path();
            let path = home.join(MATTER_DATABASE);
            let root = path.parent().unwrap();
            fs::create_dir_all(root)?;
            let db = Connection::open(&path)?;
            db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE old(i INTEGER);")?;
            db.pragma_update(None, "user_version", v)?;
            db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
            drop(db);
            let before = fs::read(&path)?;
            for detached_wal in [false, true] {
                if detached_wal {
                    let db = Connection::open(&path)?;
                    db.set_db_config(
                        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                        true,
                    )?;
                    db.execute("INSERT INTO old VALUES(1)", [])?;
                    drop(db);
                    let shm = path.with_extension("sqlite-shm");
                    if shm.exists() {
                        fs::remove_file(shm)?;
                    }
                }
                let wal = path.with_extension("sqlite-wal");
                let bytes = fs::read(&wal).ok();
                assert_eq!(bytes.is_some(), detached_wal);
                assert!(OfflineIsolation::requires_cutover(home));
                assert!(
                    matches!(MatterKernelV10::service_guard(home), Err(Error::Version(found)) if found==v)
                );
                assert_eq!(fs::read(&path)?, before);
                assert_eq!(fs::read(&wal).ok(), bytes);
                assert!(!path.with_extension("sqlite-shm").exists());
                assert_eq!(fs::read_dir(root)?.count(), 1 + usize::from(detached_wal));
            }
        }
        Ok(())
    }

    #[test]
    fn native_and_profileless_paused() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let k = MatterKernelV10::open_live(tmp.path())?;
        k.db.execute(
            "INSERT INTO workspace_writer VALUES('orphan',1,'owner',0,'paused',0)",
            [],
        )?;
        drop(k);
        let guard = OfflineIsolation::acquire(tmp.path(), true, true, true)?;
        let report = guard.inspect()?.unwrap();
        assert_eq!(report.paused[0].workspace_id, "orphan");
        assert!(report.backup.is_none());
        Ok(())
    }
    #[test]
    fn legacy_installed_and_interrupted_manifest() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().canonicalize()?;
        crate::matter::MatterStore::new(&home)
            .create_legacy_fixture()
            .unwrap();
        checkpoint(&home.join(crate::matter::MATTER_DATABASE), false)?;
        let guard = OfflineIsolation::acquire(&home, true, true, true)?;
        assert!(guard.inspect()?.is_none());
        let src = importer::SnapshotSource {
            database: Some(guard.cutover.live()),
            registrations: vec![],
            files: vec![],
        };
        guard.migrate(&src, 1)?;
        let c = &guard.cutover;
        let mut manifest = c.manifest()?;
        manifest.phase = Phase::Prepared;
        c.save(&manifest)?;
        assert!(guard.inspect()?.unwrap().backup.is_some());
        assert_eq!(c.manifest()?.phase, Phase::Installed);
        assert!(guard.inspect()?.is_some());
        Ok(())
    }

    #[test]
    fn concurrent_open_live_survives_wal_teardown_and_checkpoint_races() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().to_path_buf();
        {
            let mut k = MatterKernelV10::open_live(&home)?;
            let w = k.acquire_or_renew_workspace_lease("ws-race", "host-a", None, 100, 15_000)?;
            k.set_workspace_mode(
                "ws-race",
                "host-a",
                w.generation,
                100,
                WorkspaceMode::Active,
            )?;
        }
        let mut handles = Vec::new();
        for tid in 0..4 {
            let home = home.clone();
            handles.push(std::thread::spawn(move || -> Result<()> {
                for step in 0..25 {
                    let mut k = MatterKernelV10::open_live(&home)?;
                    if (tid + step) % 2 == 0
                        && let Some(state) = k.workspace_writer_state("ws-race")?
                    {
                        let _ = k.acquire_or_renew_workspace_lease(
                            "ws-race",
                            "host-a",
                            Some(state.generation),
                            100 + step,
                            15_000,
                        );
                    }
                    drop(k);
                }
                Ok(())
            }));
        }
        for handle in handles {
            handle.join().unwrap()?;
        }
        Ok(())
    }

    #[test]
    fn require_live_header_does_not_poison_concurrent_writer_with_sqlite_readonly() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().to_path_buf();
        let db_path = home.join(crate::matter::MATTER_DATABASE);
        {
            let mut k = MatterKernelV10::open_live(&home)?;
            k.acquire_or_renew_workspace_lease("ws-shm", "host-a", None, 100, 15_000)?;
        }
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut readers = Vec::new();
        for _ in 0..2 {
            let db_path = db_path.clone();
            let stop = stop.clone();
            readers.push(std::thread::spawn(move || -> Result<()> {
                while !stop.load(std::sync::atomic::Ordering::Acquire) {
                    require_live_header(&db_path)?;
                }
                Ok(())
            }));
        }
        let mut writers = Vec::new();
        for tid in 0..2 {
            let home = home.clone();
            writers.push(std::thread::spawn(move || -> Result<()> {
                for step in 0..100 {
                    let mut k = MatterKernelV10::open_live(&home)?;
                    let state = k.workspace_writer_state("ws-shm")?.ok_or(Error::Unknown)?;
                    let _ = k.acquire_or_renew_workspace_lease(
                        "ws-shm",
                        "host-a",
                        Some(state.generation),
                        200 + tid * 1000 + step,
                        15_000,
                    )?;
                }
                Ok(())
            }));
        }
        for w in writers {
            w.join().unwrap()?;
        }
        stop.store(true, std::sync::atomic::Ordering::Release);
        for r in readers {
            r.join().unwrap()?;
        }
        Ok(())
    }
}
