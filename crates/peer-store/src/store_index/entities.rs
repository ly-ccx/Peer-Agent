//! Each entity owns an append-only log. A batch becomes visible only when its
//! commit record (offsets and digests, no payload) is durable. Failed appends
//! remain unreferenced. The original index is the immutable revision-zero base.
use super::*;
use crate::files::FileIdentity;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::atomic::AtomicBool,
};
const COMMITS: &str = "commits.jsonl";
pub(crate) struct Source<'a> {
    pub path: &'a Path,
    root: &'a Path,
    dir: PathBuf,
    goal: bool,
}
#[derive(Serialize, Deserialize)]
struct Ref {
    key: String,
    offset: u64,
    len: usize,
    sha256: String,
}
#[derive(Serialize, Deserialize)]
struct Batch {
    base: String,
    entries: Vec<Ref>,
}
#[derive(Serialize, Deserialize)]
struct Event {
    workspace: String,
    id: String,
    revision: u64,
    op: String,
    payload: Value,
    committed_bytes: u64,
}
fn hash(id: &str) -> String {
    format!("{:x}", Sha256::digest(id.as_bytes()))
}
fn source(path: &Path) -> Option<Source<'_>> {
    if path.file_name()? != "index.jsonl" {
        return None;
    }
    let parent = path.parent()?;
    let goal = match parent.file_name()?.to_str()? {
        "conversations" => false,
        "goal-plans" => true,
        _ => return None,
    };
    let root = parent.parent()?;
    let dir = root
        .join("store-events")
        .join(if goal { "goal" } else { "conversation" });
    Some(Source {
        path,
        root,
        dir,
        goal,
    })
}
impl Source<'_> {
    fn id<'a>(&self, row: &'a Value) -> Result<&'a str> {
        row[if self.goal { "planId" } else { "id" }]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 200)
            .ok_or(BAD)
    }
    fn relative(&self) -> &'static str {
        if self.goal {
            "goal-plans/index.jsonl"
        } else {
            "conversations/index.jsonl"
        }
    }
    fn base(&self) -> Result<String> {
        Ok(files::fingerprint(&[files::raw_identity(self.path)?]))
    }
    fn head(&self) -> Result<Option<FileIdentity>> {
        if files::raw_identity(&self.root.join("store-events"))?.is_none()
            || files::raw_identity(&self.dir)?.is_none()
        {
            return Ok(None);
        }
        let head = files::raw_identity(&self.dir.join(COMMITS))?;
        if head.is_some()
            && files::read(&self.dir.join("base"), 64)?.as_deref() != Some(self.base()?.as_bytes())
        {
            return Err(StoreError::VersionChanged);
        }
        Ok(head)
    }
    fn event(&self, r: &Ref) -> Result<Event> {
        if r.key.len() != 64
            || !r.key.bytes().all(|c| c.is_ascii_hexdigit())
            || r.len > log::MAX_BYTES + 1
        {
            return Err(BAD);
        }
        let path = self.dir.join(format!("{}.jsonl", r.key));
        let (mut file, version) = files::open(&path, u64::MAX)?.ok_or(BAD)?;
        let end = r.offset.checked_add(r.len as u64).ok_or(BAD)?;
        if end > version.size {
            return Err(BAD);
        }
        file.seek(SeekFrom::Start(r.offset)).map_err(io)?;
        let mut bytes = vec![0; r.len];
        file.read_exact(&mut bytes).map_err(io)?;
        if format!("{:x}", Sha256::digest(&bytes)) != r.sha256 {
            return Err(BAD);
        }
        let event: Event =
            serde_json::from_slice(bytes.strip_suffix(b"\n").ok_or(BAD)?).map_err(|_| BAD)?;
        if hash(&event.id) != r.key
            || self.id(&event.payload)? != event.id
            || event.committed_bytes != end
            || !matches!(event.op.as_str(), "delete" | "upsert")
        {
            return Err(BAD);
        }
        Ok(event)
    }
    fn fold(
        &self,
        cancel: Option<&AtomicBool>,
        mut apply: impl FnMut(Event) -> Result<()>,
    ) -> Result<()> {
        let base = self.base()?;
        let mut versions = HashMap::new();
        log::scan_records_from(&self.dir.join(COMMITS), 0, cancel, |_, row| {
            let batch: Batch = serde_json::from_value(row.ok_or(BAD)?).map_err(|_| BAD)?;
            if batch.base != base {
                return Err(StoreError::VersionChanged);
            }
            for r in batch.entries {
                let event = self.event(&r)?;
                let prior = versions.entry(event.id.clone()).or_insert(0u64);
                if prior.checked_add(1) != Some(event.revision) {
                    return Err(BAD);
                }
                *prior = event.revision;
                apply(event)?;
            }
            Ok(())
        })?;
        Ok(())
    }
    fn project(&self, db: &Connection, e: &Event) -> Result<()> {
        let row = &e.payload;
        let deleted = e.op == "delete";
        let at = import::timestamp(row);
        let raw = log::encode_record(row)?;
        let payload = std::str::from_utf8(&raw[..raw.len() - 1]).map_err(|_| BAD)?;
        if self.goal {
            db.execute("DELETE FROM goals_index WHERE goal_id=?", [&e.id])
                .map_err(sql)?;
            db.execute(
                "INSERT INTO goals_index VALUES(?,?,?,?,?,?)",
                params![
                    e.workspace,
                    e.id,
                    e.revision,
                    if deleted {
                        "__deleted__"
                    } else {
                        row["status"].as_str().unwrap_or("")
                    },
                    at,
                    payload
                ],
            )
            .map_err(sql)?;
        } else {
            db.execute("INSERT INTO conversations_index VALUES(?,?,?,?,?,?,?) ON CONFLICT(conversation_id) DO UPDATE SET workspace=excluded.workspace,updated_at=excluded.updated_at,active=excluded.active,revision=excluded.revision,deleted=excluded.deleted,payload=excluded.payload",params![e.id,e.workspace,at,!deleted && row["status"]=="active",e.revision,deleted,payload]).map_err(sql)?;
        }
        Ok(())
    }
    fn prepare(&self, row: Value, delete: bool, revision: u64) -> Result<(Event, Ref)> {
        let id = self.id(&row)?.to_owned();
        let key = hash(&id);
        let path = self.dir.join(format!("{key}.jsonl"));
        let offset = files::raw_identity(&path)?.map_or(0, |v| v.size);
        let workspace = row["workspaceId"]
            .as_str()
            .or(row["workspacePath"].as_str())
            .unwrap_or("_unscoped")
            .to_owned();
        let mut event = Event {
            workspace,
            id,
            revision,
            op: if delete { "delete" } else { "upsert" }.into(),
            payload: row,
            committed_bytes: 0,
        };
        let line = loop {
            let line = log::encode_record(&serde_json::to_value(&event).map_err(|_| BAD)?)?;
            let end = offset.checked_add(line.len() as u64).ok_or(BAD)?;
            if event.committed_bytes == end {
                break line;
            }
            event.committed_bytes = end;
        };
        log::append_fact(&path, &line, files::raw_identity(&path)?)?;
        Ok((
            event,
            Ref {
                key,
                offset,
                len: line.len(),
                sha256: format!("{:x}", Sha256::digest(&line)),
            },
        ))
    }
    fn commit(
        &self,
        changes: Vec<(Value, bool)>,
        before: &Option<FileIdentity>,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<()> {
        if changes.is_empty() {
            return check();
        }
        let parent = log::directory(&self.root.join("store-events"))?;
        log::directory(&parent.join(if self.goal { "goal" } else { "conversation" }))?;
        let base = self.base()?;
        if self.head()?.is_none() {
            log::replace(&self.dir.join("base"), base.as_bytes(), None)?;
        }
        let mut db = open(self.root)
            .ok()
            .filter(|db| matches(&db.0, self.relative(), before).unwrap_or(false));
        let mut revisions = HashMap::new();
        if db.is_none() {
            self.fold(None, |e| {
                revisions.insert(e.id, e.revision);
                Ok(())
            })?;
        }
        let mut batch = Batch {
            base,
            entries: Vec::new(),
        };
        let mut events = Vec::new();
        for (row, deleted) in changes {
            let id = self.id(&row)?;
            let previous = if let Some(db) = &db {
                let query = if self.goal {
                    "SELECT revision FROM goals_index WHERE goal_id=?"
                } else {
                    "SELECT revision FROM conversations_index WHERE conversation_id=?"
                };
                db.0.query_row(query, [id], |r| r.get::<_, u64>(0))
                    .optional()
                    .map_err(sql)?
                    .unwrap_or(0)
            } else {
                revisions.get(id).copied().unwrap_or(0)
            };
            let (event, r) = self.prepare(row, deleted, previous.checked_add(1).ok_or(BAD)?)?;
            batch.entries.push(r);
            events.push(event);
        }
        let bytes = log::encode_record(&serde_json::to_value(&batch).map_err(|_| BAD)?)?;
        check()?;
        if files::identity(self.path)? != *before {
            return Err(StoreError::VersionChanged);
        }
        log::append_fact(&self.dir.join(COMMITS), &bytes, self.head()?)?;
        // A projection failure after the visibility boundary cannot roll back facts.
        if let Some(db) = &mut db {
            let mut project = || -> Result<()> {
                let tx =
                    db.0.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                        .map_err(sql)?;
                for event in &events {
                    self.project(&tx, event)?
                }
                advance(
                    &tx,
                    self.relative(),
                    files::identity(self.path)?,
                    events.len() as u64,
                    &bytes,
                )?;
                tx.commit().map_err(sql)
            };
            if let Err(e) = project() {
                crate::stderr_diagnostic(format_args!(
                    "store-index entity projection pending {}",
                    e.code()
                ))
            }
        }
        Ok(())
    }
}
pub(crate) fn head(path: &Path) -> Result<Option<FileIdentity>> {
    if let Some(source) = source(path) {
        return source.head();
    }
    Ok(None)
}
pub(crate) fn writable(path: &Path) -> Result<bool> {
    let Some(source) = source(path) else {
        return Ok(false);
    };
    if source.head()?.is_some() {
        return Ok(true);
    }
    if files::raw_identity(path)?.is_none() {
        return Ok(false);
    }
    let Ok(db) = open(source.root) else {
        return Ok(false);
    };
    matches(&db.0, source.relative(), &files::raw_identity(path)?)
}
pub(crate) fn single(
    path: &Path,
    row: Value,
    before: &Option<FileIdentity>,
    check: impl FnMut() -> Result<()>,
) -> Result<()> {
    source(path)
        .ok_or(BAD)?
        .commit(vec![(row, false)], before, check)
}
pub(crate) fn replace(
    path: &Path,
    stage: &Path,
    before: &Option<FileIdentity>,
    cancel: Option<&AtomicBool>,
    check: impl FnMut() -> Result<()>,
) -> Result<()> {
    let source = source(path).ok_or(BAD)?;
    let mut existing = BTreeMap::new();
    log::scan_records(path, cancel, |_, row| {
        if let Some(row) = row
            && existing.insert(source.id(&row)?.to_owned(), row).is_some()
        {
            return Err(BAD);
        }
        Ok(())
    })?;
    let mut changes = Vec::new();
    let mut seen = std::collections::HashSet::new();
    log::scan_records(stage, cancel, |_, row| {
        if let Some(row) = row {
            let id = source.id(&row)?;
            if !seen.insert(id.to_owned()) {
                return Err(BAD);
            }
            if existing.remove(id).as_ref() != Some(&row) {
                changes.push((row, false))
            }
        }
        Ok(())
    })?;
    changes.extend(existing.into_values().map(|row| (row, true)));
    source.commit(changes, before, check)
}
pub(crate) fn scan(
    path: &Path,
    cancel: Option<&AtomicBool>,
    mut visit: impl FnMut(&[u8], Option<Value>) -> Result<()>,
) -> Result<Option<FileIdentity>> {
    let source = source(path).ok_or(BAD)?;
    let version = source.head()?;
    let mut latest = BTreeMap::new();
    source.fold(cancel, |e| {
        latest.insert(e.id.clone(), e);
        Ok(())
    })?;
    log::scan_records_from(path, 0, cancel, |bytes, row| {
        if let Some(value) = &row
            && let Some(event) = latest.remove(source.id(value)?)
        {
            if event.op != "delete" {
                visit(&log::encode_record(&event.payload)?, Some(event.payload))?
            }
            return Ok(());
        }
        visit(bytes, row)
    })?;
    for event in latest.into_values() {
        if event.op != "delete" {
            visit(&log::encode_record(&event.payload)?, Some(event.payload))?
        }
    }
    if source.head()? != version {
        return Err(StoreError::VersionChanged);
    }
    Ok(version)
}
/// Track the change in live identities independently of the SQL mutations.
/// A replacement leaves the expected count unchanged; a tombstone removes one.
pub(super) fn replay(db: &Connection, path: &Path) -> Result<i64> {
    let mut delta = 0;
    if let Some(source) = source(path)
        && source.head()?.is_some()
    {
        let query = if source.goal {
            "SELECT EXISTS(SELECT 1 FROM goals_index WHERE goal_id=? AND status<>'__deleted__')"
        } else {
            "SELECT EXISTS(SELECT 1 FROM conversations_index WHERE conversation_id=? AND deleted=0)"
        };
        let mut exists = db.prepare(query).map_err(sql)?;
        source.fold(None, |event| {
            let live: bool = exists.query_row([&event.id], |r| r.get(0)).map_err(sql)?;
            delta += i64::from(event.op == "upsert") - i64::from(live);
            source.project(db, &event)
        })?;
    }
    Ok(delta)
}
