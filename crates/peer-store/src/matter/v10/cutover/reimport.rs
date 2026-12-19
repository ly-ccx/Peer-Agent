//! Offline-only replacement. Retain the previous timeline and archive together.
//! The intent fences normal opens until every rename is durable.
use super::*;
use crate::platform::sync_dir;
use std::collections::BTreeSet;

pub(super) const INTENT: &str = "reimport-pending.json";

#[derive(Serialize, serde::Deserialize)]
struct Intent {
    staging: String,
    old: String,
    next: CutoverManifest,
    directories: BTreeSet<String>,
}

fn timelines(c: &Cutover) -> Result<BTreeSet<String>> {
    clean(&c.live())?;
    let db = upgrade::connect(&c.live())?;
    upgrade::validate_full(&db)?;
    let mut dirs = BTreeSet::new();
    let mut q = db.prepare(
        "SELECT logical_conversation_id,segment_no,state,digest FROM conversation_segments",
    )?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        let name = hash(row.get::<_, String>(0)?.as_bytes());
        let dir = c.root.join(&name);
        if !fs::symlink_metadata(&dir)?.is_dir() {
            return Err(Error::Invalid);
        }
        let path = dir.join(format!("{}.jsonl", row.get::<_, i64>(1)?));
        match row.get::<_, String>(2)?.as_str() {
            "active" => match fs::symlink_metadata(&path) {
                Ok(m) if m.is_file() && m.len() == 0 => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                _ => return Err(Error::Conflict),
            },
            "sealed"
                if fs::symlink_metadata(&path)?.is_file()
                    && file_digest(&path)? == row.get::<_, String>(3)? => {}
            _ => return Err(Error::DigestConflict),
        }
        dirs.insert(name);
    }
    Ok(dirs)
}

// A valid SQLite backup cannot recover a deleted JSONL file. Compare the
// original source receipts, including empty files, before publishing any part.
// Profiles acquire their registration at install, and Journal is a derived
// projection of the verified shared prefix, so their bytes can legitimately differ.
fn input_receipts(c: &Cutover) -> Result<Vec<(String, String)>> {
    let db = upgrade::connect(&c.live())?;
    let mut q = db.prepare(
        "SELECT old_key,source_digest FROM legacy_map WHERE kind='source'
        AND json_extract(old_key,'$[1]') NOT IN ('Profile','Journal') ORDER BY old_key",
    )?;
    Ok(q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

impl OfflineIsolation {
    fn pristine(&self) -> Result<CutoverManifest> {
        let c = &self.cutover;
        for path in [c.backup(), c.live(), c.root.join(MANIFEST)] {
            if !fs::symlink_metadata(path)?.is_file() {
                return Err(Error::Invalid);
            }
        }
        let m = c.manifest()?;
        clean(&c.backup())?;
        let mut detached = false;
        for suffix in ["-journal", "-wal", "-shm"] {
            let mut path = c.live().into_os_string();
            path.push(suffix);
            match fs::symlink_metadata(path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
                Ok(meta)
                    if meta.is_file()
                        && (suffix == "-shm" || (suffix == "-wal" && meta.len() == 0)) =>
                {
                    detached = true
                }
                _ => return Err(Error::Conflict),
            }
        }
        // Exact image identity covers every table, including retained domains
        // and edits to existing rows that a count-based check would miss.
        if m.phase != Phase::Installed
            || !fs::metadata(c.backup())?.permissions().readonly()
            || file_digest(&c.backup())? != m.source
            || file_digest(&c.live())? != m.target
        {
            return Err(Error::Conflict);
        }
        if detached {
            use rusqlite::OpenFlags;
            let db = Connection::open_with_flags(
                c.live(),
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )?;
            // SQLite opens WAL lazily. Read the header so last-close cleanup
            // runs even when the abandoned WAL has never contained a frame.
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?;
            db.close().map_err(|(_, e)| e)?;
            clean(&c.live())?;
            if file_digest(&c.live())? != m.target {
                return Err(Error::Conflict);
            }
        }
        Ok(m)
    }

    pub fn reimport_from_backup(
        &self,
        build: impl FnOnce(&OfflineIsolation) -> Result<()>,
    ) -> Result<()> {
        let c = &self.cutover;
        if c.root.join(INTENT).try_exists()? {
            return self.finish_reimport();
        }
        let m = self.pristine()?;
        let mut dirs = timelines(c)?;
        let tmp = tempfile::Builder::new()
            .prefix("reimport-")
            .tempdir_in(&c.root)?;
        let root = tmp.path().join("new");
        fs::create_dir(&root)?;
        fs::create_dir(tmp.path().join("prior"))?;
        let stage = Self {
            home: self.home.clone(),
            _lifetime: self._lifetime.try_clone()?,
            cutover: Cutover::acquire(&root)?,
        };
        let mut copy = File::create_new(stage.cutover.live())?;
        std::io::copy(&mut File::open(c.backup())?, &mut copy)?;
        copy.sync_all()?;
        drop(copy);
        build(&stage)?;
        let next = stage.pristine()?;
        if input_receipts(c)? != input_receipts(&stage.cutover)?
            || next.source != m.source
            || dirs != timelines(&stage.cutover)?
            || self.pristine()?.target != m.target
            || dirs != timelines(c)?
        {
            return Err(Error::Conflict);
        }
        drop(stage);
        dirs.insert("legacy_archive".into());
        for dir in &dirs {
            if !fs::symlink_metadata(c.root.join(dir))?.is_dir()
                || !fs::symlink_metadata(root.join(dir))?.is_dir()
            {
                return Err(Error::Invalid);
            }
        }
        let intent = Intent {
            staging: tmp
                .path()
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or(Error::Invalid)?
                .into(),
            old: m.target,
            next,
            directories: dirs,
        };
        sync_dir(&root)?;
        sync_dir(tmp.path())?;
        let _ = tmp.keep();
        publish(&c.root, INTENT, &serde_json::to_vec(&intent)?)?;
        self.finish_reimport()
    }

    fn finish_reimport(&self) -> Result<()> {
        let c = &self.cutover;
        let intent: Intent = serde_json::from_slice(&fs::read(c.root.join(INTENT))?)?;
        if !intent.staging.starts_with("reimport-")
            || !intent
                .staging
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || intent.next.phase != Phase::Installed
            || file_digest(&c.backup())? != intent.next.source
        {
            return Err(Error::Invalid);
        }
        let tmp = c.root.join(intent.staging);
        let new = tmp.join("new");
        let prior = tmp.join("prior");
        for dir in [&tmp, &new, &prior] {
            if !fs::symlink_metadata(dir)?.is_dir() {
                return Err(Error::Invalid);
            }
        }
        clean(&c.live())?;
        let staged = new.join("matters.sqlite");
        let replace = staged.try_exists()?;
        if replace && file_digest(&c.live())? != intent.old {
            return Err(Error::Conflict);
        }
        let image = if replace { staged.clone() } else { c.live() };
        clean(&image)?;
        if !fs::symlink_metadata(&image)?.is_file() || file_digest(&image)? != intent.next.target {
            return Err(Error::DigestConflict);
        }
        checkpoint(&image, true)?;
        for name in intent.directories {
            if name != "legacy_archive"
                && !(name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err(Error::Invalid);
            }
            let target = c.root.join(&name);
            if !prior.join(&name).try_exists()? {
                fs::rename(&target, prior.join(&name))?;
                sync_dir(&prior)?;
                sync_dir(&c.root)?;
            }
            if new.join(&name).try_exists()? {
                fs::rename(new.join(&name), &target)?;
                sync_dir(&new)?;
                sync_dir(&c.root)?;
            }
            if !fs::symlink_metadata(target)?.is_dir() {
                return Err(Error::Conflict);
            }
        }
        if replace {
            fs::rename(staged, c.live())?;
            sync_dir(&c.root)?;
        }
        c.save(&intent.next)?;
        fs::remove_file(c.root.join(INTENT))?;
        sync_dir(&c.root)?;
        Ok(())
    }
}
