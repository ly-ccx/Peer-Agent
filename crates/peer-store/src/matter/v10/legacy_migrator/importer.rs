//! Offline descriptor. Bindings are supplied by the registration snapshot, separately
//! from file metadata. A chain lists root then its verified handoffs in link order.
use super::{legacy_archive::*, *};
use ArchiveRecordKind::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
};
#[derive(Clone, Serialize)]
pub struct Registration {
    /// Allocated once in the trusted registration snapshot, before import.
    pub logical_conversation_id: String,
    /// Explicit v9 scope. Otherwise match the registered workspace or bot key.
    pub legacy_scope: Option<String>,
    pub scope: ArchiveScope,
    pub chain: Vec<String>,
    pub siblings: BTreeSet<String>,
    pub threads: BTreeMap<String, String>,
}
#[derive(Clone, Serialize)]
pub struct SourceFile {
    /// Number of distinct messages preceding this physical segment, excluding aliases.
    pub ordinal_base: i64,
    pub scope: ArchiveScope,
    pub bound_to: Option<ArchiveScope>,
    pub kind: ArchiveRecordKind,
    pub conversation: String,
    pub parent: Option<String>,
    pub physical_id: String,
    pub path: PathBuf,
    pub generation: i64,
    pub legacy_key: String,
    pub summary: String,
    pub expected_digest: Option<String>,
}
#[derive(Clone, Serialize)]
pub struct SnapshotSource {
    pub database: Option<PathBuf>,
    pub registrations: Vec<Registration>,
    pub files: Vec<SourceFile>,
}
pub struct ImportOptions {
    pub max_segment_messages: usize,
    pub batch_budget: Option<usize>,
    pub now_ms: i64,
}
pub struct ImportProgress {
    pub complete: bool,
    pub snapshot_id: String,
    pub segments_written: usize,
}
pub(super) fn file_digest(path: &Path) -> Result<String> {
    let mut h = Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}
pub(super) fn publish(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(data)?;
    f.as_file().sync_all()?;
    f.persist(dir.join(name)).map_err(|e| e.error)?;
    crate::platform::sync_dir(dir)?;
    Ok(())
}
fn copy_blob(root: &Path, f: &SourceFile, authorized: bool) -> Result<ArchiveEntry> {
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    let mut reader = BufReader::new(File::open(&f.path)?);
    let mut h = Sha256::new();
    let (mut bytes, mut line_boundary) = (0, 0);
    let mut chunks = vec![];
    let mut buf = vec![0; 1024 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let slice = &buf[..n];
        if let Some(i) = slice.iter().rposition(|x| *x == b'\n') {
            line_boundary = bytes + i as u64 + 1
        }
        bytes += n as u64;
        h.update(slice);
        chunks.push(hash(slice));
        tmp.write_all(slice)?;
    }
    let digest = format!("{:x}", h.finalize());
    let path = root.join(&digest);
    if !path.try_exists()? {
        tmp.as_file().sync_all()?;
        #[cfg(unix)]
        {
            let mut p = tmp.as_file().metadata()?.permissions();
            p.set_readonly(true);
            tmp.as_file().set_permissions(p)?;
            tmp.persist_noclobber(&path).map_err(|e| e.error)?;
        }
        #[cfg(not(unix))]
        {
            let persisted = tmp.persist_noclobber(&path).map_err(|e| e.error)?;
            persisted.sync_all()?;
            let mut p = persisted.metadata()?.permissions();
            p.set_readonly(true);
            persisted.set_permissions(p)?;
        }
    } else if file_digest(&path)? != digest {
        return Err(Error::DigestConflict);
    }
    Ok(ArchiveEntry {
        scope: f.scope.clone(),
        kind: f.kind,
        legacy_key: f.legacy_key.clone(),
        citation: f.path.to_str().ok_or(Error::Invalid)?.into(),
        summary: f.summary.clone(),
        digest,
        bytes,
        line_boundary,
        chunks,
        generation: f.generation,
        authorized,
    })
}
fn linked(reg: &Registration, files: &[SourceFile]) -> bool {
    let mut seen = BTreeSet::new();
    !reg.chain.is_empty()
        && reg.chain.iter().enumerate().all(|(i, c)| {
            let matches = files
                .iter()
                .filter(|f| {
                    f.scope == reg.scope && matches!(f.kind, Root | H) && f.conversation == *c
                })
                .collect::<Vec<_>>();
            !c.is_empty()
                && seen.insert(c)
                && !reg.siblings.contains(c)
                && !matches.is_empty()
                && matches.iter().all(|f| {
                    f.bound_to.as_ref() == Some(&reg.scope)
                        && f.kind == if i == 0 { Root } else { H }
                        && f.parent.as_ref() == i.checked_sub(1).map(|j| &reg.chain[j])
                })
        })
        && !files.iter().any(|f| {
            f.scope == reg.scope
                && matches!(f.kind, Root | H)
                && !reg.chain.contains(&f.conversation)
        })
}
impl SnapshotSource {
    /// A resumed import must use the alias recorded by the first committed batch.
    pub(super) fn bound_snapshot<'a>(
        &'a self,
        db: &Connection,
    ) -> Result<std::borrow::Cow<'a, Self>> {
        let mut snapshot = std::borrow::Cow::Borrowed(self);
        let mut lookup=db.prepare("SELECT m.new_id FROM legacy_map m JOIN logical_conversations l
            ON m.workspace_id=l.workspace_id AND m.old_key=l.bot_id AND m.new_id=l.logical_conversation_id
            WHERE m.workspace_id=? AND m.old_key=? AND m.kind='conversation' AND m.disposition='mapped'")?;
        for (i, r) in self.registrations.iter().enumerate() {
            let mapped: Option<String> = lookup
                .query_row(params![r.scope.workspace_id, r.scope.bot_id], |row| {
                    row.get(0)
                })
                .optional()?;
            if let Some(l) = mapped
                && l != r.logical_conversation_id
            {
                snapshot.to_mut().registrations[i].logical_conversation_id = l;
            }
        }
        Ok(snapshot)
    }
    pub(super) fn logical(&self, scope: &ArchiveScope) -> Result<&str> {
        self.registrations
            .iter()
            .find(|r| &r.scope == scope)
            .map(|r| r.logical_conversation_id.as_str())
            .ok_or(Error::Unknown)
    }
}
fn explicit_time(m: &Value) -> Option<i64> {
    let parse = |v: &Value| {
        chrono::DateTime::parse_from_rfc3339(v.as_str()?)
            .ok()
            .map(|t| t.timestamp_millis())
    };
    m["message_created_at_utc_ms"]
        .as_i64()
        .or_else(|| parse(&m["createdAt"]))
        .or_else(|| m["timestamp"].as_i64())
        .or_else(|| parse(&m["timestamp"]))
}
fn stage(
    db: &Connection,
    logical: &str,
    path: &Path,
    f: &SourceFile,
    e: &ArchiveEntry,
) -> Result<()> {
    let mut insert = db.prepare_cached("INSERT INTO history VALUES(?,?,?,?,?,?,?,?)")?;
    let mut prev = None;
    let mut previous_time = None;
    let lines = || Ok::<_, Error>(BufReader::new(File::open(path)?).lines());
    for (index, line) in lines()?.enumerate() {
        let line = line?;
        let m: Value = serde_json::from_str(&line)?;
        let time = if let Some(t) = explicit_time(&m) {
            t
        } else {
            if ["message_created_at_utc_ms", "createdAt", "timestamp"]
                .iter()
                .any(|k| m.get(k).is_some())
                || !(matches!(m["kind"].as_str(), Some("direct_tool_step" | "system_card"))
                    || m["id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("lifecycle-")))
            {
                return Err(Error::Unknown);
            }
            if previous_time.is_none() {
                for next in lines()? {
                    previous_time = explicit_time(&serde_json::from_str(&next?)?);
                    if previous_time.is_some() {
                        break;
                    }
                }
            }
            previous_time.ok_or(Error::Unknown)?
        };
        previous_time = Some(time);
        let ordinal = m
            .get("original_ordinal")
            .map_or_else(|| f.ordinal_base.checked_add(index as i64), Value::as_i64)
            .filter(|o| *o >= 0 && prev.is_none_or(|p| p < *o))
            .ok_or(Error::Unknown)?;
        prev = Some(ordinal);
        let id = m["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(Error::Unknown)?;
        if m.get("conversationId")
            .is_some_and(|s| s != &f.conversation)
        {
            return Err(Error::Unknown);
        }
        insert.execute(params![
            logical,
            time,
            f.conversation,
            ordinal,
            id,
            e.digest,
            f.physical_id,
            line
        ])?;
    }
    Ok(())
}
fn classify(
    db: &Connection,
    archive: &Path,
    src: &SnapshotSource,
    entries: &[ArchiveEntry],
) -> Result<()> {
    db.execute_batch("CREATE TEMP TABLE history(l TEXT,t INTEGER,c TEXT,o INTEGER,id TEXT,d TEXT,p TEXT,line TEXT);
CREATE INDEX temp.sort_history ON history(l,t,c,o);
CREATE INDEX temp.ordinals ON history(l,c,o);
CREATE TEMP TABLE sources(w TEXT,k TEXT PRIMARY KEY,l TEXT,p TEXT,d TEXT,proof TEXT,state TEXT);")?;
    let mut physical = BTreeMap::new();
    for (f, e) in src.files.iter().zip(entries) {
        let l = src.logical(&f.scope).ok();
        let registration = src.registrations.iter().find(|r| r.scope == f.scope);
        let key = json!([f.scope, f.kind, f.legacy_key, f.path]).to_string();
        let direct = matches!(f.kind, Root | H | Sibling);
        let valid = registration.is_some_and(|r| match f.kind {
            Root | H => linked(r, &src.files),
            Sibling => {
                r.siblings.contains(&f.conversation)
                    && !r.chain.contains(&f.conversation)
                    && f.parent.is_none()
            }
            _ => true,
        });
        let state = if f.bound_to.is_none()
            || registration.is_none()
            || f.expected_digest.as_ref().is_some_and(|d| *d != e.digest)
            || (f.kind == Cursor
                && !entries.iter().any(|q| {
                    q.kind == Queue
                        && q.scope == f.scope
                        && q.authorized
                        && q.bytes > 0
                        && q.legacy_key == "input-queue.jsonl"
                })
                && !queue::empty_cursor(&archive.join(&e.digest))?)
            || (matches!(f.kind, Queue | Journal) && e.line_boundary != e.bytes)
            || f.ordinal_base < 0
            || f.generation < 0
        {
            "unknown"
        } else if f.bound_to.as_ref() != Some(&f.scope) {
            "archive"
        } else if !valid || !e.authorized {
            "unknown"
        } else if !direct {
            "archive"
        } else if f.physical_id.is_empty()
            || f.conversation.is_empty()
            || e.line_boundary != e.bytes
        {
            "unknown"
        } else if let Some(old) = physical.get(&f.physical_id) {
            if old == &(l, &f.conversation, &e.digest, e.bytes, e.line_boundary) {
                "alias"
            } else {
                db.execute(
                    "UPDATE sources SET state='unknown' WHERE p=?",
                    [&f.physical_id],
                )?;
                "unknown"
            }
        } else {
            physical.insert(
                &f.physical_id,
                (l, &f.conversation, &e.digest, e.bytes, e.line_boundary),
            );
            match stage(db, l.ok_or(Error::Unknown)?, &archive.join(&e.digest), f, e) {
                Ok(()) => "mapped",
                Err(Error::Invalid | Error::Unknown) => "unknown",
                Err(e) => return Err(e),
            }
        };
        db.execute(
            "INSERT INTO sources VALUES(?,?,?,?,?,?,?)",
            params![
                f.scope.workspace_id,
                key,
                l,
                f.physical_id,
                e.digest,
                json!([f, e]).to_string(),
                state
            ],
        )?;
    }
    db.execute_batch("UPDATE sources SET state='unknown' WHERE p IN (SELECT p FROM history JOIN (SELECT l,c,o FROM history GROUP BY l,c,o HAVING count(*)>1) USING(l,c,o));
UPDATE sources SET state='unknown' WHERE p IN (SELECT p FROM sources WHERE state='unknown' AND p!='');
DELETE FROM history WHERE p IN (SELECT p FROM sources WHERE state='unknown');
CREATE TEMP TABLE ordered AS SELECT row_number() OVER(PARTITION BY l ORDER BY t,c,o) AS seq,* FROM history;
CREATE UNIQUE INDEX temp.ordered_seq ON ordered(l,seq); DROP TABLE history;")?;
    Ok(())
}
fn seal(
    db: &Connection,
    dir: &Path,
    s: &ArchiveScope,
    l: &str,
    no: i64,
    first: i64,
    limit: usize,
) -> Result<i64> {
    let mut q = db.prepare(
        "SELECT t,c,o,id,d,p,line FROM ordered WHERE l=?1 AND seq>=?3 ORDER BY seq LIMIT ?2",
    )?;
    let mut rows = q.query(params![l, limit, first])?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let segment = hash(json!([l, no]).to_string().as_bytes());
    let (mut end, mut seq) = (0i64, first);
    let mut insert = db.prepare_cached("INSERT INTO
            timeline_outbox(deterministic_message_id,entity_kind,entity_id,purpose,target_logical_conversation_id,seq,payload_json,payload_digest,state,next_due_at)
            VALUES(?,'legacy',?,'history',?,?,?,?,'acked',0)")?;
    let mut mapping =
        db.prepare_cached("INSERT INTO legacy_map VALUES(?,'message',?,?,?,?,'mapped')")?;
    let mut index = db.prepare_cached("INSERT INTO message_index VALUES(?,?,?,?)")?;
    let mut sha = Sha256::new();
    let mut buf = std::io::BufWriter::new(tmp.as_file_mut());
    while let Some(r) = rows.next()? {
        let (time, c, o, id, d, p, line): (i64, String, i64, String, String, String, String) = (
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
        );
        let key = json!([s.workspace_id, s.bot_id, c, id, o]).to_string();
        let msg =
            deterministic_message_id(&s.workspace_id, &s.bot_id, l, "legacy", &key, "history");
        let proof = json!({"bot_id":s.bot_id,"source_legacy_conversation_id":c,"original_message_id":id,"original_ordinal":o,"message_created_at_utc_ms":time,"physical_segment_digest":d,"physical_segment_id":p});
        let payload = json!({"source":proof,"message":serde_json::from_str::<Value>(&line)?});
        let body = payload.to_string();
        let digest = hash(body.as_bytes());
        let mut data = serde_json::to_vec(
            &json!({"id":msg,"conversation":l,"seq":seq,"digest":digest,"payload":payload}),
        )?;
        data.push(b'\n');
        sha.update(&data);
        buf.write_all(&data)?;
        end += data.len() as i64;
        insert.execute(params![msg, key, l, seq, body, digest])?;
        mapping.execute(params![
            s.workspace_id,
            key,
            msg,
            hash(line.as_bytes()),
            proof.to_string()
        ])?;
        index.execute(params![msg, segment, digest, end])?;
        seq += 1;
    }
    buf.flush()?;
    drop(buf);
    if seq == first {
        return Ok(first);
    }
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(format!("{no}.jsonl")))
        .map_err(|e| e.error)?;
    let digest = format!("{:x}", sha.finalize());
    let manifest = json!([segment, no, first, seq - 1, end, digest]).to_string();
    publish(dir, &format!("{no}.manifest"), manifest.as_bytes())?;
    db.execute("INSERT INTO
            conversation_segments(logical_conversation_id,segment_no,segment_id,manifest_ref,first_seq,last_seq,digest,state)
            VALUES(?,?,?,'manifest',?,?,?,'sealed')", params![l, no, segment, first, seq - 1, digest])?;
    Ok(seq)
}
fn backup(src: &Path, dir: &Path) -> Result<String> {
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(src, flags)?;
    let tmp = tempfile::NamedTempFile::new_in(dir)?;
    db.backup("main", tmp.path(), None)?;
    let digest = file_digest(tmp.path())?;
    let path = dir.join(&digest);
    if !path.try_exists()? {
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(path).map_err(|e| e.error)?;
    }
    Ok(digest)
}
pub fn import_snapshot(
    src: &SnapshotSource,
    root: &Path,
    opt: &ImportOptions,
) -> Result<ImportProgress> {
    fs::create_dir_all(root)?;
    import_guarded(src, root, opt, cutover::writer_guard(root)?)
}

pub(super) fn import_guarded(
    src: &SnapshotSource,
    root: &Path,
    opt: &ImportOptions,
    guard: File,
) -> Result<ImportProgress> {
    if opt.max_segment_messages == 0 || (src.registrations.is_empty() && src.database.is_none()) {
        return Err(Error::Invalid);
    }
    let mut scopes = BTreeSet::new();
    let mut logical_ids = BTreeSet::new();
    for r in &src.registrations {
        let uuid = uuid::Uuid::parse_str(&r.logical_conversation_id).map_err(|_| Error::Invalid)?;
        if uuid.get_version_num() != 4
            || uuid.to_string() != r.logical_conversation_id
            || !logical_ids.insert(uuid)
            || !scopes.insert(&r.scope)
            || r.scope.workspace_id.is_empty()
            || r.scope.bot_id.is_empty()
        {
            return Err(Error::Invalid);
        }
    }
    let archive = root.join("legacy_archive");
    fs::create_dir_all(&archive)?;

    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("migration.lock"))?;
    fs2::FileExt::try_lock_exclusive(&lock)?;
    let candidate = root.canonicalize()?.join("candidate.sqlite");
    let bound = if candidate.try_exists()? {
        let db = Connection::open_with_flags(
            &candidate,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        version(&db)?;
        src.bound_snapshot(&db)?
    } else {
        std::borrow::Cow::Borrowed(src)
    };
    let src = bound.as_ref();
    let source_db = src
        .database
        .as_ref()
        .map(|p| backup(p, &archive))
        .transpose()?;
    let mut entries = vec![];
    for f in &src.files {
        let authorized = src.registrations.iter().any(|r| {
            r.scope == f.scope
                && Some(&r.scope) == f.bound_to.as_ref()
                && (f.kind != MatterThread || r.threads.get(&f.legacy_key) == Some(&f.conversation))
        });
        entries.push(copy_blob(&archive, f, authorized)?)
    }
    for (f, e) in src.files.iter().zip(&entries) {
        if file_digest(&f.path)? != e.digest {
            return Err(Error::DigestConflict);
        }
    }
    let snapshot_id = hash(&serde_json::to_vec(&(
        src,
        &source_db,
        &entries,
        opt.max_segment_messages,
    ))?);
    let identity = archive.join("snapshot");
    if identity.try_exists()? {
        if fs::read_to_string(identity)? != snapshot_id {
            return Err(Error::DigestConflict);
        }
    } else {
        if root.join("candidate.sqlite").try_exists()? {
            return Err(Error::Conflict);
        }
        publish(&archive, "snapshot", snapshot_id.as_bytes())?;
    }
    publish(&archive, "database.json", &serde_json::to_vec(&source_db)?)?;
    publish(&archive, "catalog.json", &serde_json::to_vec(&entries)?)?;
    publish(
        &archive,
        "retention.json",
        &serde_json::to_vec(
            &json!({"minimumDays":90,"minimumStableReleases":2,"requireBoth":true,"userDeletionAndLegalErasureFirst":true,"siblings":entries.iter().filter(|e|e.kind==Sibling).collect::<Vec<_>>()}),
        )?,
    )?;
    let dest = root.join("candidate.sqlite");
    if !dest.try_exists()? {
        upgrade::upgrade_registered(
            source_db.as_ref().map(|d| archive.join(d)).as_deref(),
            &dest,
            Some(&src.registrations),
        )?
    }
    let mut k = MatterKernelV10::open_guarded(root, &dest, guard)?;
    let mut progress = ImportProgress {
        snapshot_id: snapshot_id.clone(),
        complete: false,
        segments_written: 0,
    };
    let tx =
        k.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    classify(&tx, &archive, src, &entries)?;
    for r in &src.registrations {
        let s = &r.scope;
        let w = &s.workspace_id;
        let l = src.logical(s)?.to_owned();
        tx.execute(
            "INSERT OR IGNORE INTO workspace_writer VALUES(?,1,'migration',0,'paused',0)",
            [w],
        )?;
        tx.execute("INSERT OR IGNORE INTO logical_conversations(logical_conversation_id,workspace_id,bot_id) VALUES(?,?,?)", params![l, w, s.bot_id])?;
        if !tx.prepare("SELECT 1 FROM logical_conversations WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=?")?.exists(params![w, s.bot_id, l])? {
            return Err(Error::Conflict);
        }
        tx.execute(
            "INSERT OR IGNORE INTO legacy_map VALUES(?,'conversation',?,?,?,?,'mapped')",
            params![
                w,
                s.bot_id,
                l,
                hash(s.bot_id.as_bytes()),
                json!({"root":r.chain.first()}).to_string()
            ],
        )?;
        if !tx.prepare("SELECT 1 FROM legacy_map WHERE workspace_id=? AND kind='conversation' AND old_key=? AND new_id=? AND disposition='mapped'")?.exists(params![w,s.bot_id,l])? {return Err(Error::Conflict);}
        tx.execute(
            "INSERT OR IGNORE INTO data_migration_markers VALUES(?,10,?,?,'0',?,'copying',1,?)",
            params![w, l, snapshot_id, snapshot_id, opt.now_ms],
        )?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO legacy_map SELECT w,'source',k,l,d,proof,state FROM sources",
        [],
    )?;
    tx.execute("INSERT OR IGNORE INTO data_migration_markers SELECT w,10,k,?,'0',d,'copying',1,? FROM sources", params![snapshot_id, opt.now_ms])?;
    tx.execute("INSERT OR IGNORE INTO legacy_map SELECT
            scope,'activity',activity_id,activity_id,'',payload_json,'mapped' FROM matter_activities JOIN
            matters USING(matter_id)", [])?;
    tx.commit()?;
    for s in scopes {
        let l = src.logical(s)?.to_owned();
        let w = &s.workspace_id;
        let (_lock, dir) = v10_timeline::locked(root, &l)?;
        loop {
            let tx =
                k.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
            let (first, no, mode, cursor): (i64, i64, String, String) =
                tx.query_row("SELECT next_seq,(SELECT count(*) FROM conversation_segments WHERE
            logical_conversation_id=?1),mode,cursor_json FROM logical_conversations JOIN workspace_writer
            USING(workspace_id) JOIN data_migration_markers USING(workspace_id) WHERE logical_conversation_id=?1
            AND source=?1 AND snapshot_id=?2 AND migration=10", params![l, snapshot_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?;
            if cursor == "\"done\"" {
                if !tx.prepare("SELECT 1 FROM conversation_segments WHERE logical_conversation_id=? AND state='active'")?.exists([&l])?
                    || tx
                        .prepare("SELECT 1 FROM sources x LEFT JOIN data_migration_markers m ON x.w=m.workspace_id AND x.k=m.source
            AND m.migration=10 WHERE x.l=? AND (m.snapshot_id IS NOT ? OR m.digest IS NOT x.d OR m.cursor_json
            IS NOT ?)")?
                        .exists(params![l, snapshot_id, cursor])?
                {
                    return Err(Error::Corrupt);
                }
                break;
            }
            if mode != "paused" || cursor != (first - 1).to_string() {
                return Err(Error::Conflict);
            }
            if opt.batch_budget == Some(progress.segments_written) {
                return Ok(progress);
            }
            let next = seal(&tx, &dir, s, &l, no, first, opt.max_segment_messages)?;
            if next == first {
                tx.execute("INSERT INTO
            conversation_segments(logical_conversation_id,segment_no,segment_id,manifest_ref,first_seq,state)
            VALUES(?,?,?,'manifest',?,'active')", params![l, no, id(), first])?;
                super::legacy_window::seal_ranges(&tx, w, &l)?;
                import_facts(&tx, s, &archive, src, &entries)?;
                receipts::reconcile(&tx, s, &l, opt.now_ms)?;
            } else {
                tx.execute(
                    "UPDATE logical_conversations SET next_seq=? WHERE logical_conversation_id=?",
                    params![next, l],
                )?;
                progress.segments_written += 1;
            }
            let value = if next == first {
                "\"done\"".to_string()
            } else {
                (next - 1).to_string()
            };
            tx.execute("UPDATE data_migration_markers SET cursor_json=?,revision=revision+1,updated_at=? WHERE
            workspace_id=? AND (source=? OR source IN (SELECT k FROM sources WHERE l=?)) AND state='copying'", params![value, opt.now_ms, w, l, l])?;
            tx.commit()?;
            if next == first {
                break;
            }
        }
    }
    progress.complete = true;
    Ok(progress)
}
mod facts;
mod physical;
mod queue;
mod receipts;
use facts::import_facts;
pub use physical::{conversation_index, conversation_sources};
