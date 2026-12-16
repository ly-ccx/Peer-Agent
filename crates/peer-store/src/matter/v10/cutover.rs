//! Participating connections hold the shared version guard until SQLite closes.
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
    let f = lock(root)?;
    fs2::FileExt::try_lock_shared(&f)?;
    Ok(f)
}
pub(super) fn clean(path: &Path) -> Result<()> {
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
        upgrade::validate(&db)?;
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
    File::open(path)?.sync_all()?;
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
    pub(super) fn finish_initialization(self) -> Result<()> {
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
    pub(super) fn prepare(&self, now: i64) -> Result<()> {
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
            let mut perms = tmp.as_file().metadata()?.permissions();
            perms.set_readonly(true);
            tmp.as_file().set_permissions(perms)?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(self.backup()).map_err(|e| e.error)?;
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
    pub(super) fn install(&self) -> Result<Phase> {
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
        if super::super::erasure::archive_blocked(&self.root) {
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

// SQLite can create a WAL index even on a read-only connection. Read the
// header before opening SQLite. A zero version can be a WAL-only first commit.
pub(super) fn require_live_header(path: &Path) -> Result<()> {
    use std::io::Read;
    let mut header = [0u8; 64];
    File::open(path)?.read_exact(&mut header)?;
    if &header[..16] != b"SQLite format 3\0" {
        return Err(Error::Corrupt);
    }
    let version = i32::from_be_bytes(header[60..64].try_into().map_err(|_| Error::Corrupt)?);
    if version != 10 {
        return Err(Error::Version(version.into()));
    }
    Ok(())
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
        let path = super::super::MatterStore::new(&home)
            .admitted_path()
            .map_err(|_| Error::Invalid)?;
        let cutover = Cutover::acquire(path.parent().ok_or(Error::Invalid)?)?;
        Ok(Self {
            home,
            _lifetime: lifetime,
            cutover,
        })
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
            != self.home.join(super::super::MATTER_DATABASE)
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
            let file = File::open(entry.path())?;
            let mut perms = file.metadata()?.permissions();
            if !perms.readonly() {
                perms.set_readonly(true);
                file.set_permissions(perms)?;
                file.sync_all()?;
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
