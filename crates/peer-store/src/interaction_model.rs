//! Disposable, source-fenced Bot interaction projection. Canonical history
//! and its writer/lease checks remain the authority for execution.
use crate::{
    ConversationStore, StoreError,
    conversation_records::{ConversationRecords, message_id},
    durable_jsonl as log, files,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

mod window_groups;
use window_groups::{CollapseRun, WindowScan, advance_run};

const TAIL_BYTES: u64 = 1024 * 1024;
const WINDOW_BYTES: usize = 256 * 1024;
// Preserve existing conditional-read tokens when only the disposable
// quiet projection changes. Bump the wire version for visible changes.
const WINDOW_VERSION: u32 = 8;
const MODEL_SCHEMA: u32 = 9;
type ProjectRecord = fn(&Path, &str, Value) -> InteractionRecord;

#[derive(Default)]
pub struct InteractionRecord {
    pub visible: Option<Value>,
    pub turn: Option<Value>,
    pub card_fact: Option<Value>,
    pub summary: bool,
    pub directory_preview: bool,
    /// An eligible public record may share a display slot with its adjoining peers.
    pub window_group: Option<String>,
    pub window_break: bool,
}

#[derive(Default)]
pub struct DirectoryInteractionFacts {
    pub cards: Vec<Value>,
    pub activity: Option<Value>,
    pub preview: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InteractionChange {
    Window,
    Unchanged,
    Refresh,
    Delta {
        base_source_version: String,
        continuation: Option<String>,
    },
}

pub struct InteractionQuery<'a> {
    pub limit: usize,
    pub before: Option<&'a str>,
    pub scope_key: &'a str,
    pub source_version: Option<&'a str>,
    pub delta_cursor: Option<&'a str>,
    pub accept_fragments: bool,
    pub verify_on_miss: bool,
}

pub struct InteractionWindow {
    pub messages: Vec<Value>,
    pub turns: HashMap<String, Value>,
    pub has_more: bool,
    pub source_version: String,
    pub change: InteractionChange,
}

/// Optional sibling projection, never part of the public messages array.
#[derive(Clone, Debug, Default)]
pub struct QuietWindow {
    pub turns: Vec<Value>,
    pub first: Option<String>,
    pub before: Option<String>,
    pub has_more: bool,
    pub degraded: bool,
}
impl QuietWindow {
    fn bounds(&mut self, messages: &[Value], more: bool) {
        self.first = messages
            .first()
            .and_then(|m| m["createdAt"].as_str())
            .map(str::to_owned);
        self.has_more = more;
    }
    fn indexed(
        &mut self,
        db: &Connection,
        before: Option<&str>,
        messages: &[Value],
        more: bool,
    ) -> Result<(), StoreError> {
        self.bounds(messages, more);
        if let Some(id) = before {
            self.before = db
                .query_row(
                    "SELECT json_extract(payload,'$.createdAt') FROM visible WHERE id=?1",
                    [id],
                    |r| r.get(0),
                )
                .map_err(invalid)?;
        }
        let start = if more {
            self.first.as_deref().unwrap_or("")
        } else {
            ""
        };
        let end = self.before.as_deref().unwrap_or("~");
        let mut q=db.prepare("SELECT payload FROM turns t WHERE json_extract(payload,'$.createdAt')>=?1 AND json_extract(payload,'$.createdAt')<?2
 AND (json_type(payload,'$.quietSummary')='object' OR json_extract(payload,'$.meta.replyCommittedId')='silent' OR
 (json_extract(payload,'$.turnKind')='wake' AND NOT EXISTS (SELECT 1 FROM visible v WHERE v.turn_id=t.id AND json_extract(v.payload,'$.kind')='agent_reply')))
 ORDER BY json_extract(payload,'$.createdAt') DESC,id DESC LIMIT 129").map_err(invalid)?;
        for row in q
            .query_map([start, end], |r| r.get::<_, String>(0))
            .map_err(invalid)?
        {
            self.turns.push(decode(&row.map_err(invalid)?)?);
        }
        Ok(())
    }
}
pub struct InteractionReader<'a> {
    records: ConversationRecords<'a>,
    model: PathBuf,
    workspace: &'a str,
    root: PathBuf,
    scope: [(PathBuf, Option<files::FileIdentity>); 3],
    #[cfg(windows)]
    physical_sources: [Option<(u64, u64)>; 3],
    projection_version: String,
    scope_epoch: String,
    version: String,
    project: ProjectRecord,
}

#[derive(Serialize, Deserialize)]
struct Published {
    schema: u32,
    version: String,
    projection_version: String,
    scope_epoch: String,
    provisional: bool,
    revision: u64,
    body_key: Option<(u64, u64)>,
    bytes: u64,
    count: u64,
    hash: [u8; 32],
    previous: Option<AppendBoundary>,
    window_tail: Option<CollapseRun>,
    /// Committed message excluded by a live terminal marker. Later patches of
    /// that same message keep this prefix readable.
    #[serde(default)]
    excluded: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct AppendBoundary {
    version: String,
    count: u64,
}

pub fn public_content_fragment(
    row: &Value,
    id: &str,
    attachment_id: Option<&str>,
    field: Option<&str>,
    offset: usize,
) -> Result<Option<Value>, StoreError> {
    let text = match (attachment_id, field) {
        (None, None) => row["content"].as_str().or_else(|| row["text"].as_str()),
        (None, Some(field @ ("content" | "text"))) => row[field].as_str(),
        (Some(attachment_id), Some(field @ ("text" | "dataUrl" | "url"))) => row["attachments"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == attachment_id))
            .and_then(|row| row[field].as_str()),
        _ => return Err(StoreError::InvalidInput),
    }
    .ok_or(StoreError::NotFound)?;
    if offset > text.len() || !text.is_char_boundary(offset) {
        return Err(StoreError::InvalidInput);
    }
    let mut end = (offset + 32 * 1024).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }

    Ok(Some(serde_json::json!({
        "messageId":id, "attachmentId":attachment_id, "field":field,
        "byteOffset":offset, "nextByte":(end < text.len()).then_some(end),
        "byteLength":text.len(), "text":&text[offset..end],
    })))
}

fn invalid(_: rusqlite::Error) -> StoreError {
    StoreError::HistoryCorrupt
}

fn query_version(source: &str, query: &str) -> String {
    format!("{source}.{:x}", Sha256::digest(query))
}

fn source_bytes(version: &str) -> Option<u64> {
    version.split('.').nth(2)?.parse().ok()
}

// The version is opaque to consumers. The canonical file identity and length
// let a bounded fallback distinguish an append from an atomic history rewrite
// even while the disposable SQLite index has no matching append boundary.
fn same_history(previous: &str, current: &str) -> bool {
    fn boundary(version: &str) -> Option<(&str, u64, &str, &str)> {
        let (_, suffix) = version.split_once('.')?;
        let (generation, suffix) = suffix.split_once('.')?;
        let (bytes, suffix) = suffix.split_once('.')?;
        let (body, query) = suffix.split_once('.')?;
        Some((generation, bytes.parse().ok()?, body, query))
    }
    let Some((generation, bytes, body, query)) = boundary(previous) else {
        return false;
    };
    boundary(current).is_some_and(|(new_generation, new_bytes, new_body, new_query)| {
        generation == new_generation
            && query == new_query
            && (new_bytes > bytes || (new_bytes == bytes && new_body == body))
    })
}

impl ConversationStore {
    pub fn interaction_reader<'a>(
        &self,
        workspace: &'a str,
        id: &'a str,
        project: ProjectRecord,
    ) -> Result<InteractionReader<'a>, StoreError> {
        if !crate::valid_id(id, false) || !crate::valid_id(workspace, true) {
            return Err(StoreError::InvalidInput);
        }
        let home = self.directory.parent().ok_or(StoreError::InvalidInput)?;
        let root = fs::canonicalize(home).map_err(|_| StoreError::ReadFailed)?;
        let records = match ConversationRecords::open_for_read(&self.directory, id) {
            Ok(records) => records,
            Err(StoreError::NotFound)
                if files::identity(&self.directory.join(format!("{id}.jsonl")))?.is_some() =>
            {
                return Err(StoreError::HistoryMissing);
            }
            Err(error) => return Err(error),
        };
        let index = files::fingerprint(std::slice::from_ref(&records.row.version));
        let source = records.snapshot(Vec::new()).source_revision;
        let scope = serde_json::to_vec(&(WINDOW_VERSION, &root, workspace, id))
            .map_err(|_| StoreError::InvalidInput)?;
        let namespace = format!("{:x}", Sha256::digest(scope));
        let scope_path = |path: PathBuf| -> Result<_, StoreError> {
            Ok((path.clone(), files::identity(&path)?))
        };
        let scope = [
            scope_path(root.join("projects").join(workspace).join("profile.json"))?,
            scope_path(root.join("projects/registry.json"))?,
            scope_path(root.join("project-runtime").join(workspace).join("turns"))?,
        ];
        #[cfg(windows)]
        let physical_sources = physical_sources(&records)?;
        #[cfg(windows)]
        let source = format!(
            "{source}:{:?}:{:?}",
            physical_sources[1], physical_sources[2]
        );
        #[cfg(windows)]
        let index = format!("{index}:{:?}", physical_sources[0]);
        let scopes = scope.each_ref().map(|(_, id)| id.clone());
        let projection_version = format!(
            "{:x}",
            Sha256::digest(format!(
                "{namespace}:{source}:{}",
                files::fingerprint(&scopes[2..])
            ))
        );
        let scope_epoch = files::fingerprint(&scopes);
        #[cfg(not(windows))]
        let body_key = records
            .body_version
            .as_ref()
            .map(|body| (body.dev, body.ino));
        #[cfg(windows)]
        let body_key = physical_sources[1];
        let history_generation = Sha256::digest(format!(
            "{namespace}:{body_key:?}:{}",
            files::fingerprint(std::slice::from_ref(&records.stream_version))
        ));
        let body_bytes = records.body_version.as_ref().map_or(0, |body| body.size);
        let body_stamp = files::fingerprint(std::slice::from_ref(&records.body_version));
        let version = format!(
            "{:x}.{history_generation:x}.{body_bytes}.{body_stamp}",
            Sha256::digest(format!("{projection_version}:{index}:{scope_epoch}"))
        );
        let model = root
            .join("cache/read-models/interactions/rust-v5")
            .join(format!("{namespace}-{MODEL_SCHEMA}.sqlite"));
        Ok(InteractionReader {
            records,
            model,
            workspace,
            root,
            scope,
            #[cfg(windows)]
            physical_sources,
            projection_version,
            scope_epoch,
            version,
            project,
        })
    }
}

#[cfg(windows)]
fn physical_sources(
    records: &ConversationRecords<'_>,
) -> Result<[Option<(u64, u64)>; 3], StoreError> {
    let key = |path: &Path| {
        if files::identity(path)?.is_some() {
            crate::platform::physical_file_key(path).map(Some)
        } else {
            Ok(None)
        }
    };
    Ok([
        key(&records.index)?,
        key(&records.body)?,
        key(&records.stream)?,
    ])
}

impl InteractionReader<'_> {
    fn open_model(&self) -> Result<(Connection, Published), StoreError> {
        open_model(&self.model)
    }

    fn body_key(&self) -> Option<(u64, u64)> {
        #[cfg(not(windows))]
        {
            self.records
                .body_version
                .as_ref()
                .map(|body| (body.dev, body.ino))
        }
        #[cfg(windows)]
        {
            self.physical_sources[1]
        }
    }

    /// A terminal patch rewrites only the stream file. The committed body
    /// prefix already published for that excluded message stays current.
    fn committed_prefix_matches(&self, published: &Published) -> bool {
        let Some(excluded) = self.records.excluded() else {
            return false;
        };
        published.excluded.as_deref() == Some(excluded)
            && published.scope_epoch == self.scope_epoch
            && published.revision == self.records.revision
            && published.body_key == self.body_key()
            && published.bytes
                == self
                    .records
                    .body_version
                    .as_ref()
                    .map_or(0, |body| body.size)
    }

    fn model_current(&self, published: &Published) -> bool {
        published.projection_version == self.projection_version
            || self.committed_prefix_matches(published)
    }

    fn checked_model(&self) -> Result<(Connection, Published), StoreError> {
        match self.open_model() {
            Ok((db, published)) if self.model_current(&published) => Ok((db, published)),
            _ => {
                schedule(self)?;
                Err(StoreError::ReadModelRebuilding)
            }
        }
    }

    pub fn source_revision(&self) -> &str {
        &self.version
    }

    pub fn check(&self) -> Result<(), StoreError> {
        self.records.check()?;
        #[cfg(windows)]
        if physical_sources(&self.records)? != self.physical_sources {
            return Err(StoreError::VersionChanged);
        }
        for (path, identity) in &self.scope {
            if files::identity(path)? != *identity {
                return Err(StoreError::VersionChanged);
            }
        }
        Ok(())
    }

    /// A published committed prefix stays readable across later patches of the
    /// same excluded message. Body, scope, and that message id stay strict.
    fn confirm_read(&self) -> Result<(), StoreError> {
        match self.check() {
            Ok(()) => Ok(()),
            Err(StoreError::VersionChanged)
                if committed_prefix_stable(self).is_ok()
                    && self
                        .open_model()
                        .is_ok_and(|(_, published)| self.committed_prefix_matches(&published)) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    pub fn window(&self, query: InteractionQuery<'_>) -> Result<InteractionWindow, StoreError> {
        self.window_with_quiet(query, None)
    }
    pub fn window_with_quiet(
        &self,
        query: InteractionQuery<'_>,
        mut quiet: Option<&mut QuietWindow>,
    ) -> Result<InteractionWindow, StoreError> {
        let InteractionQuery {
            limit,
            before,
            scope_key: query,
            source_version: offered_version,
            delta_cursor: continuation,
            accept_fragments,
            verify_on_miss,
        } = query;
        let source_version = query_version(&self.version, query);
        let full_window_change = match offered_version {
            Some(offered) if !same_history(offered, &source_version) => InteractionChange::Refresh,
            _ => InteractionChange::Window,
        };
        let offered_bytes = offered_version
            .filter(|_| before.is_none() && full_window_change == InteractionChange::Window)
            .and_then(source_bytes);
        let mut window = match self.checked_model() {
            Ok((db, published)) => {
                if let Some(out) = quiet.as_mut()
                    && offered_version.is_some()
                {
                    // Delta and unchanged responses still describe the full current tail.
                    let load = || -> Result<_, StoreError> {
                        let seq = match before {
                            Some(id) => db
                                .query_row(
                                    "SELECT coalesce(window_start,seq) FROM visible WHERE id=?1",
                                    [id],
                                    |r| r.get(0),
                                )
                                .map_err(invalid)?,
                            None => published.count.saturating_add(1),
                        };
                        let rows = query_rows(&db, seq, 0, limit, false)?;
                        self.bounded_page(rows, limit, true, accept_fragments)
                    };
                    if load()
                        .and_then(|(messages, _, more)| out.indexed(&db, before, &messages, more))
                        .is_err()
                    {
                        out.degraded = true;
                    }
                }
                if offered_version == Some(source_version.as_str()) && continuation.is_none() {
                    self.check()?;
                    return Ok(InteractionWindow {
                        messages: Vec::new(),
                        turns: HashMap::new(),
                        has_more: false,
                        source_version,
                        change: InteractionChange::Unchanged,
                    });
                }
                // An append that changes an old display slot cannot be expressed
                // by the append-only delta contract, even across skipped versions.
                let replaced = if let Some(bytes) = offered_bytes {
                    db.query_row(
                        "SELECT EXISTS (
                           SELECT 1 FROM visible AS head
                           JOIN visible AS first ON first.seq=head.window_start
                           WHERE head.window_payload IS NOT NULL AND head.offset>=?1
                             AND first.offset<?1
                         )",
                        [bytes],
                        |row| row.get::<_, bool>(0),
                    )
                    .map_err(invalid)?
                } else {
                    false
                };
                let delta = published
                    .previous
                    .filter(|prev| {
                        !replaced
                            && before.is_none()
                            && offered_version.is_some_and(|offered| {
                                offered == query_version(&prev.version, query)
                            })
                    })
                    .and_then(|prev| {
                        let after = match continuation {
                            Some(cursor) => {
                                let (target, row) = cursor.rsplit_once('.')?;
                                if target != source_version {
                                    return None;
                                }
                                row.parse::<u64>().ok()?
                            }
                            None => prev.count,
                        };
                        (after >= prev.count && after <= published.count).then_some((prev, after))
                    });
                if let Some((prev, after)) = delta {
                    let rows =
                        query_rows(&db, published.count.saturating_add(1), after, limit, true)?;
                    let (messages, last, has_more) =
                        self.bounded_page(rows, limit, false, accept_fragments)?;
                    let turns = linked_turns(&db, &messages)?;
                    InteractionWindow {
                        messages,
                        turns,
                        has_more,
                        source_version: source_version.clone(),
                        change: InteractionChange::Delta {
                            base_source_version: query_version(&prev.version, query),
                            continuation: last
                                .filter(|_| has_more)
                                .map(|last| format!("{source_version}.{last}")),
                        },
                    }
                } else {
                    let before_seq = if let Some(anchor) = before {
                        db.query_row(
                            "SELECT coalesce(window_start,seq) FROM visible WHERE id=?1",
                            [anchor],
                            |r| r.get::<_, u64>(0),
                        )
                        .optional()
                        .map_err(invalid)?
                        .unwrap_or(published.count.saturating_add(1))
                    } else {
                        published.count.saturating_add(1)
                    };
                    let rows = query_rows(&db, before_seq, 0, limit, false)?;
                    let (messages, _, has_more) =
                        self.bounded_page(rows, limit, true, accept_fragments)?;
                    if offered_version.is_none()
                        && let Some(out) = quiet.as_mut()
                    {
                        out.degraded = out.indexed(&db, before, &messages, has_more).is_err();
                    }
                    let turns = linked_turns(&db, &messages)?;
                    InteractionWindow {
                        messages,
                        turns,
                        has_more,
                        source_version,
                        change: if replaced {
                            InteractionChange::Refresh
                        } else {
                            full_window_change
                        },
                    }
                }
            }
            Err(StoreError::ReadModelRebuilding) => {
                let tail = match self.tail() {
                    Err(StoreError::ReadModelRebuilding) if verify_on_miss => {
                        return self.compatibility_window(
                            limit,
                            before,
                            source_version,
                            full_window_change,
                            accept_fragments,
                            offered_bytes,
                        );
                    }
                    result => result?,
                };
                let mut scan = WindowScan::new(limit, before, offered_bytes);
                let mut turns = HashMap::new();
                let mut replies = std::collections::HashSet::new();
                let mut first_visible = true;
                let tail_start = tail.rows.first().map(|row| row.0);
                for (offset, _, row) in tail.rows {
                    if let Some(turn) = row.turn {
                        turns.insert(message_id(&turn)?.to_owned(), turn);
                    }
                    if let Some(message) = row.visible {
                        if let Some(out) = quiet.as_mut() {
                            if before.is_some_and(|id| message["id"] == id) {
                                out.before = message["createdAt"].as_str().map(str::to_owned);
                            }
                            if message["kind"] == "agent_reply" {
                                replies.insert(
                                    message["turnId"].as_str().unwrap_or_default().to_owned(),
                                );
                            }
                        }
                        scan.push(
                            offset,
                            message,
                            row.window_group,
                            first_visible && !tail.complete,
                        )?;
                        first_visible = false;
                    } else if row.window_break {
                        scan.run = None;
                        first_visible = false;
                    }
                }
                if !tail.complete && !scan.tail_is_sufficient() {
                    // A repeated host failure can fill the entire tail. Scan
                    // that case with bounded memory so the first open can
                    // return real history while the index builds.
                    if verify_on_miss || (before.is_none() && scan.partial_first.is_some()) {
                        return self.compatibility_window(
                            limit,
                            before,
                            source_version,
                            full_window_change,
                            accept_fragments,
                            offered_bytes,
                        );
                    }
                    return Err(StoreError::ReadModelRebuilding);
                }
                let replaced = scan.replaced
                    || !tail.complete
                        && offered_bytes
                            .zip(tail_start)
                            .is_some_and(|(bytes, start)| bytes <= start);
                let (messages, _, has_more) = self.bounded_page(
                    scan.rows.into_iter().rev().collect(),
                    limit,
                    true,
                    accept_fragments,
                )?;
                let mut has_more = has_more || !tail.complete;
                if messages.is_empty() {
                    has_more = false;
                }
                if let Some(out) = quiet {
                    out.bounds(&messages, has_more);
                    out.turns = turns
                        .iter()
                        .filter(|(id, _)| !replies.contains(*id))
                        .map(|(_, turn)| turn.clone())
                        .collect();
                }
                InteractionWindow {
                    messages,
                    turns,
                    has_more,
                    source_version,
                    change: if replaced {
                        InteractionChange::Refresh
                    } else {
                        full_window_change
                    },
                }
            }
            Err(error) => return Err(error),
        };
        if matches!(window.change, InteractionChange::Delta { .. }) && window.messages.is_empty() {
            // Canonical additions which only change internal rows need a new
            // version even though the public delta body is empty.
            window.has_more = false;
        }
        self.confirm_read()?;
        Ok(window)
    }

    /// The existing Rust window API requires an exact result for a stable
    /// source after operations such as compaction. A verified streaming read
    /// serves it until the background model publishes. Interactive RPCs use
    /// the bounded tail or a structured rebuilding state instead.
    fn compatibility_window(
        &self,
        limit: usize,
        before: Option<&str>,
        source_version: String,
        change: InteractionChange,
        accept_fragments: bool,
        offered_bytes: Option<u64>,
    ) -> Result<InteractionWindow, StoreError> {
        let mut scan = WindowScan::new(limit, before, offered_bytes);
        let mut offset = 0;
        let count = self.records.scan(None, |line, row, committed| {
            let start = offset;
            offset += line.len() as u64;
            if let Some(row) = row.filter(|_| committed && !scan.found_before) {
                let record = (self.project)(&self.root, self.workspace, row);
                if let Some(message) = record.visible {
                    scan.push(start, message, record.window_group, false)?;
                } else if record.window_break {
                    scan.run = None;
                }
            }
            Ok(())
        })?;
        verify_count(&self.records, count)?;
        let (messages, _, clipped) = self.bounded_page(
            scan.rows.into_iter().rev().collect(),
            limit,
            true,
            accept_fragments,
        )?;
        let ids: HashSet<_> = messages
            .iter()
            .filter_map(|message| message["turnId"].as_str())
            .collect();
        let mut turns = HashMap::new();
        if !ids.is_empty() {
            self.records.scan(None, |_, row, committed| {
                if let Some(row) = row.filter(|row| {
                    committed && row["id"].as_str().is_some_and(|id| ids.contains(id))
                }) && let Some(turn) = (self.project)(&self.root, self.workspace, row).turn
                {
                    turns.insert(message_id(&turn)?.to_owned(), turn);
                }
                Ok(())
            })?;
        }
        self.check()?;
        Ok(InteractionWindow {
            messages,
            turns,
            has_more: scan.trimmed || clipped,
            source_version,
            change: if scan.replaced {
                InteractionChange::Refresh
            } else {
                change
            },
        })
    }

    pub fn content_fragment(
        &self,
        id: &str,
        attachment_id: Option<&str>,
        field: Option<&str>,
        offset: usize,
    ) -> Result<Option<Value>, StoreError> {
        let (db, _) = self.checked_model()?;
        let position: Option<u64> = db
            .query_row("SELECT offset FROM visible WHERE id=?1", [id], |r| r.get(0))
            .optional()
            .map_err(invalid)?;
        let Some(position) = position else {
            self.check()?;
            return Ok(None);
        };
        let row = self.read_public_record(id, position)?;
        let fragment = public_content_fragment(&row, id, attachment_id, field, offset)?;
        self.check()?;
        Ok(fragment)
    }

    /// Display-only anchor texts. A cold cache leaves historical lookup to
    /// the caller's existing canonical compatibility path.
    pub fn anchor_texts(&self) -> Result<HashMap<String, String>, StoreError> {
        let (db, _) = self.checked_model()?;
        let mut statement = db
            .prepare("SELECT id,offset,payload FROM visible")
            .map_err(invalid)?;
        let rows = statement
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(invalid)?;
        let mut anchors = HashMap::new();
        for row in rows {
            let (id, offset, payload) = row.map_err(invalid)?;
            let mut value = decode(&payload)?;
            if !value["contentFragment"].is_null() {
                value = self.read_public_record(&id, offset)?;
            }
            if let Some(text) = value["content"].as_str() {
                anchors.insert(id, text.to_owned());
            }
        }
        self.check()?;
        Ok(anchors)
    }

    fn read_public_record(&self, id: &str, position: u64) -> Result<Value, StoreError> {
        let (mut file, file_version) =
            files::open_logical(&self.records.body, u64::MAX)?.ok_or(StoreError::HistoryMissing)?;
        if Some(file_version) != self.records.body_version {
            return Err(StoreError::VersionChanged);
        }
        file.seek(SeekFrom::Start(position))
            .map_err(|_| StoreError::ReadFailed)?;
        let mut bytes = Vec::new();
        BufReader::new(file)
            .take(log::MAX_BYTES as u64 + 2)
            .read_until(b'\n', &mut bytes)
            .map_err(|_| StoreError::ReadFailed)?;
        if bytes.last() != Some(&b'\n') || bytes.len() > log::MAX_BYTES + 1 {
            return Err(StoreError::HistoryCorrupt);
        }
        let row = peer_protocol::decode_json_bounded(&bytes[..bytes.len() - 1], log::RECORD_LIMITS)
            .map_err(|_| StoreError::HistoryCorrupt)?
            .value;
        if message_id(&row)? != id {
            return Err(StoreError::VersionChanged);
        }
        self.check()?;
        Ok(row)
    }

    pub fn latest_visible(&self) -> Result<Option<Value>, StoreError> {
        let value = match self.checked_model() {
            Ok((db, _)) => db
                .query_row(
                    "SELECT payload FROM visible ORDER BY seq DESC LIMIT 1",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(invalid)?
                .map(|s| decode(&s))
                .transpose()?,
            Err(StoreError::ReadModelRebuilding) => {
                let tail = self.tail()?;
                let value = tail
                    .rows
                    .into_iter()
                    .rev()
                    .find_map(|(_, _, row)| row.visible);
                if value.is_none() && !tail.complete {
                    return Err(StoreError::ReadModelRebuilding);
                }
                value
            }
            Err(e) => return Err(e),
        };
        self.check()?;
        Ok(value)
    }

    /// Read a chronological page of projected, committed messages. The
    /// exclusive cursor uses the canonical record sequence, including rows
    /// filtered by the public projection. An append leaves earlier positions
    /// unchanged. A replacement history uses its own positions.
    pub fn recent_visible<T>(
        &self,
        limit: usize,
        before_seq: Option<u64>,
        project: impl Fn(&Value) -> Option<T>,
    ) -> Result<(Vec<(u64, T)>, bool), StoreError> {
        if !(1..=200).contains(&limit)
            || before_seq.is_some_and(|seq| seq == 0 || seq > i64::MAX as u64)
        {
            return Err(StoreError::InvalidInput);
        }
        let before = before_seq.unwrap_or(i64::MAX as u64);
        let mut newest = Vec::new();
        match self.checked_model() {
            Ok((db, _)) => {
                let mut stmt = db
                    .prepare("SELECT seq, payload FROM visible WHERE seq < ?1 ORDER BY seq DESC")
                    .map_err(invalid)?;
                let mut rows = stmt.query([before]).map_err(invalid)?;
                while let Some(row) = rows.next().map_err(invalid)? {
                    let message = decode(
                        row.get_ref(1)
                            .map_err(invalid)?
                            .as_str()
                            .map_err(|_| StoreError::HistoryCorrupt)?,
                    )?;
                    if let Some(message) = project(&message) {
                        newest.push((row.get(0).map_err(invalid)?, message));
                        if newest.len() > limit {
                            break;
                        }
                    }
                }
            }
            Err(StoreError::ReadModelRebuilding) => {
                match self.tail() {
                    Ok(tail) => {
                        let count = if tail.complete {
                            Some(tail.rows.len() as u64)
                        } else {
                            self.records.row.metadata["messageCount"].as_u64()
                        };
                        if let Some(count) = count {
                            newest.extend(
                                (1..=count)
                                    .rev()
                                    .zip(tail.rows.into_iter().rev())
                                    .filter_map(|(seq, (_, _, record))| {
                                        (seq < before)
                                            .then_some(record.visible)
                                            .flatten()
                                            .as_ref()
                                            .and_then(&project)
                                            .map(|message| (seq, message))
                                    })
                                    .take(limit + 1),
                            );
                            if tail.complete || newest.len() > limit {
                                self.confirm_read()?;
                                return Ok(chronological_page(newest, limit));
                            }
                        }
                    }
                    Err(StoreError::ReadModelRebuilding) => {}
                    Err(error) => return Err(error),
                }

                // A cold index can lack the requested cursor or have an active
                // commit marker. Verify the canonical source with one row and
                // at most one page of safe projections in memory.
                let mut page = VecDeque::new();
                let mut seq = 0;
                let count = self.records.scan(None, |_, row, committed| {
                    if let Some(row) = row {
                        seq += 1;
                        if committed
                            && seq < before
                            && let Some(message) = (self.project)(&self.root, self.workspace, row)
                                .visible
                                .as_ref()
                                .and_then(&project)
                        {
                            if page.len() > limit {
                                page.pop_front();
                            }
                            page.push_back((seq, message));
                        }
                    }
                    Ok(())
                })?;
                verify_count(&self.records, count)?;
                newest = page.into_iter().rev().collect();
            }
            Err(error) => return Err(error),
        }
        self.confirm_read()?;
        Ok(chronological_page(newest, limit))
    }

    pub fn delivered(
        &self,
        ids: &HashSet<&str>,
        verify_on_miss: bool,
    ) -> Result<HashSet<String>, StoreError> {
        let found = match self.checked_model() {
            Ok((db, _)) => {
                let mut statement = db
                    .prepare("SELECT 1 FROM deliveries WHERE id=?1")
                    .map_err(invalid)?;
                let mut found = HashSet::new();
                for id in ids {
                    if statement.exists([id]).map_err(invalid)? {
                        found.insert((*id).to_owned());
                    }
                }
                found
            }
            Err(StoreError::ReadModelRebuilding) => {
                if !verify_on_miss
                    && self
                        .records
                        .body_version
                        .as_ref()
                        .is_some_and(|body| body.size > TAIL_BYTES)
                {
                    // The first interaction page already reads the bounded
                    // tail. Its independent pending section can await an
                    // exact delivery index when that tail cannot prove absence.
                    return Err(StoreError::ReadModelRebuilding);
                }
                let tail = self.tail().and_then(|tail| {
                    let found: HashSet<_> = tail
                        .rows
                        .into_iter()
                        .filter_map(|(_, id, _)| {
                            id.strip_prefix("input-")
                                .filter(|id| ids.contains(id))
                                .map(str::to_owned)
                        })
                        .collect();
                    if tail.complete || found.len() == ids.len() {
                        Ok(found)
                    } else {
                        Err(StoreError::ReadModelRebuilding)
                    }
                });
                match tail {
                    // The compatibility API promises exact deduplication even
                    // before the disposable projection has caught up. The
                    // interactive first page leaves this state independent.
                    Err(StoreError::ReadModelRebuilding) if verify_on_miss => {
                        let mut found = HashSet::new();
                        let count = self.records.scan(None, |_, row, committed| {
                            if let Some(row) = row.filter(|_| committed)
                                && let Some(input) = message_id(&row)?.strip_prefix("input-")
                                && ids.contains(input)
                            {
                                found.insert(input.to_owned());
                            }
                            Ok(())
                        })?;
                        verify_count(&self.records, count)?;
                        found
                    }
                    result => result?,
                }
            }
            Err(e) => return Err(e),
        };
        self.confirm_read()?;
        Ok(found)
    }

    pub fn directory_facts(&self) -> Result<DirectoryInteractionFacts, StoreError> {
        let (facts, latest, preview) = match self.checked_model() {
            Ok((db, _)) => {
                let mut stmt = db
                    .prepare("SELECT payload FROM card_facts ORDER BY seq")
                    .map_err(invalid)?;
                let records = stmt
                    .query_map([], |r| r.get::<_, String>(0))
                    .map_err(invalid)?;
                let rows = records
                    .map(|raw| decode(&raw.map_err(invalid)?))
                    .collect::<Result<Vec<_>, _>>()?;
                let latest = db
                    .query_row(
                        "SELECT coalesce(window_payload,payload) FROM visible WHERE summary=1
                         ORDER BY seq DESC LIMIT 1",
                        [],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(invalid)?
                    .map(|raw| decode(&raw))
                    .transpose()?;
                let preview = db.query_row(
                    "SELECT payload FROM visible WHERE directory_preview=1 ORDER BY seq DESC LIMIT 1",
                    [], |r| r.get::<_, String>(0),
                ).optional().map_err(invalid)?.map(|raw| decode(&raw)).transpose()?;
                (rows, latest, preview)
            }
            Err(StoreError::ReadModelRebuilding) => {
                let tail = self.tail()?;
                let mut facts = Vec::new();
                let mut latest = None;
                let mut preview = None;
                let mut run = None;
                let mut first_public = true;
                let mut partial = None;
                let mut latest_partial = false;
                for (offset, _, row) in tail.rows {
                    if let Some(fact) = row.card_fact {
                        facts.push(fact);
                    }
                    if let Some(mut message) = row.visible {
                        let joined =
                            advance_run(&mut run, row.window_group, offset, offset, &message)?
                                .is_some();
                        if let Some(run) = &run {
                            if first_public && !tail.complete {
                                partial = Some(run.first_seq);
                            }
                            if joined {
                                run.annotate(&mut message);
                            }
                        }
                        if row.directory_preview {
                            preview = Some(message.clone());
                        }
                        if row.summary {
                            latest_partial = run
                                .as_ref()
                                .is_some_and(|run| Some(run.first_seq) == partial);
                            latest = Some(message);
                        }
                        first_public = false;
                    } else if row.window_break {
                        run = None;
                        first_public = false;
                    }
                }
                if latest_partial || (preview.is_none() && !tail.complete) {
                    return Err(StoreError::ReadModelRebuilding);
                }
                (facts, latest, preview)
            }
            Err(e) => return Err(e),
        };
        self.check()?;
        Ok(DirectoryInteractionFacts {
            cards: facts,
            activity: latest,
            preview,
        })
    }

    pub fn card_facts(&self) -> Result<Vec<Value>, StoreError> {
        let rows = match self.checked_model() {
            Ok((db, _)) => {
                let mut stmt = db
                    .prepare("SELECT payload FROM card_facts ORDER BY seq")
                    .map_err(invalid)?;
                let records = stmt
                    .query_map([], |r| r.get::<_, String>(0))
                    .map_err(invalid)?;
                records
                    .map(|raw| decode(&raw.map_err(invalid)?))
                    .collect::<Result<Vec<_>, _>>()?
            }
            Err(StoreError::ReadModelRebuilding) => {
                // Card projection is a low-priority read. Its legacy response
                // includes older resolved facts, so preserve them even when
                // the disposable projection has yet to be published.
                let mut rows = Vec::new();
                let count = self.records.scan(None, |_, row, committed| {
                    if let Some(fact) = row
                        .filter(|_| committed)
                        .and_then(|row| (self.project)(&self.root, self.workspace, row).card_fact)
                    {
                        rows.push(fact);
                    }
                    Ok(())
                })?;
                verify_count(&self.records, count)?;
                rows
            }
            Err(e) => return Err(e),
        };
        self.check()?;
        Ok(rows)
    }

    fn bounded_page(
        &self,
        rows: Vec<WindowRow>,
        limit: usize,
        reverse: bool,
        accept_fragments: bool,
    ) -> Result<(Vec<Value>, Option<u64>, bool), StoreError> {
        let budget = if accept_fragments {
            WINDOW_BYTES
        } else {
            log::MAX_BYTES
        };
        let mut bytes = 0;
        let mut more = false;
        let mut messages = Vec::new();
        let mut last = None;
        for row in rows {
            if messages.len() == limit {
                more = true;
                break;
            }
            let mut size = row.payload.len();
            let mut message = decode(&row.payload)?;
            if !accept_fragments && requires_canonical(&message) {
                let duplicates = message["meta"]["collapsedDuplicates"].clone();
                message = self.read_public_record(message_id(&message)?, row.offset)?;
                if let Some(fields) = message.as_object_mut() {
                    fields.remove("rounds");
                }
                if !duplicates.is_null() {
                    message["meta"]["collapsedDuplicates"] = duplicates;
                }
                size = encode(&message)?.len();
            }
            if bytes + size > budget && (accept_fragments || !messages.is_empty()) {
                more = true;
                break;
            }
            last = Some(row.seq);
            bytes += size;
            messages.push(message);
        }
        if more && messages.is_empty() {
            return Err(StoreError::HistoryLimit);
        }
        if reverse {
            messages.reverse();
        }
        Ok((messages, last, more))
    }

    fn tail(&self) -> Result<Tail, StoreError> {
        // A provisional boundary can precede the tail by any number of rows.
        if self.records.marker.is_some() {
            return Err(StoreError::ReadModelRebuilding);
        }
        let Some((mut file, version)) = files::open_logical(&self.records.body, u64::MAX)? else {
            verify_count(&self.records, 0)?;
            return Ok(Tail {
                complete: true,
                rows: Vec::new(),
            });
        };
        let start = version.size.saturating_sub(TAIL_BYTES);
        // A bounded suffix cannot reconcile a body write ahead of its index.
        // The background validator can settle the record count without
        // accepting any unproven tail as a committed window.
        if start > 0
            && self.records.row.version.as_ref().is_some_and(|index| {
                // Windows records creation time in changed_ns. An older index
                // can be updated after creating the body. Compare both body
                // stamps against the last index write there, not its birth.
                let index_change = if cfg!(windows) {
                    index.modified_ns
                } else {
                    index.changed_ns
                };
                version.modified_ns > index.modified_ns || version.changed_ns > index_change
            })
        {
            return Err(StoreError::ReadModelRebuilding);
        }
        file.seek(SeekFrom::Start(start))
            .map_err(|_| StoreError::ReadFailed)?;
        let mut bytes = Vec::new();
        file.take(TAIL_BYTES)
            .read_to_end(&mut bytes)
            .map_err(|_| StoreError::ReadFailed)?;
        self.check()?;
        if bytes.len() as u64 != version.size - start {
            return Err(StoreError::VersionChanged);
        }
        if !bytes.is_empty() && bytes.last() != Some(&b'\n') {
            return Err(StoreError::HistoryCorrupt);
        }
        let first = if start == 0 {
            0
        } else {
            bytes
                .iter()
                .position(|&byte| byte == b'\n')
                .ok_or(StoreError::ReadModelRebuilding)?
                + 1
        };
        let mut rows = Vec::new();
        let mut offset = start + first as u64;
        for line in bytes[first..].split_inclusive(|&byte| byte == b'\n') {
            let position = offset;
            offset += line.len() as u64;
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let value =
                peer_protocol::decode_json_bounded(&line[..line.len() - 1], log::RECORD_LIMITS)
                    .map_err(|_| StoreError::HistoryCorrupt)?
                    .value;
            let id = message_id(&value)?.to_owned();
            rows.push((
                position,
                id,
                (self.project)(&self.root, self.workspace, value),
            ));
        }
        if start == 0 {
            verify_count(&self.records, rows.len() as u64)?;
        } else if self.records.row.metadata["messageCount"]
            .as_u64()
            .is_some_and(|count| count <= rows.len() as u64)
        {
            return Err(StoreError::VersionChanged);
        }
        Ok(Tail {
            complete: start == 0,
            rows,
        })
    }
}

struct Tail {
    complete: bool,
    rows: Vec<(u64, String, InteractionRecord)>,
}

fn chronological_page<T>(mut newest: Vec<T>, limit: usize) -> (Vec<T>, bool) {
    let has_older = newest.len() > limit;
    newest.truncate(limit);
    newest.reverse();
    (newest, has_older)
}

fn verify_count(records: &ConversationRecords<'_>, actual: u64) -> Result<(), StoreError> {
    if records.row.metadata["messageCount"].is_number() && records.indexed_count(actual)? != actual
    {
        return Err(StoreError::VersionChanged);
    }
    if records.revision > 0 && records.body_version.is_none() {
        return Err(StoreError::HistoryMissing);
    }
    Ok(())
}

fn encode(message: &Value) -> Result<String, StoreError> {
    serde_json::to_string(message).map_err(|_| StoreError::HistoryCorrupt)
}

fn decode(raw: &str) -> Result<Value, StoreError> {
    serde_json::from_str(raw).map_err(|_| StoreError::HistoryCorrupt)
}

fn open_model(path: &Path) -> Result<(Connection, Published), StoreError> {
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Err(StoreError::NotFound);
    }
    let db =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(invalid)?;
    let raw: String = db
        .query_row("SELECT payload FROM source", [], |r| r.get(0))
        .map_err(invalid)?;
    let source: Published = serde_json::from_str(&raw).map_err(|_| StoreError::HistoryCorrupt)?;
    let tables: u32 = db
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table'
        AND name IN ('source','visible','turns','deliveries','card_facts')",
            [],
            |r| r.get(0),
        )
        .map_err(invalid)?;
    if source.schema != MODEL_SCHEMA || tables != 5 {
        return Err(StoreError::HistoryCorrupt);
    }
    Ok((db, source))
}

struct WindowRow {
    seq: u64,
    offset: u64,
    payload: String,
}

fn requires_canonical(message: &Value) -> bool {
    !message["contentFragment"].is_null()
        || message["attachments"]
            .as_array()
            .is_some_and(|attachments| {
                attachments
                    .iter()
                    .any(|attachment| !attachment["contentFragment"].is_null())
            })
}

fn query_rows(
    db: &Connection,
    before: u64,
    lower: u64,
    limit: usize,
    ascending: bool,
) -> Result<Vec<WindowRow>, StoreError> {
    let sql = if ascending {
        "SELECT seq,offset,coalesce(window_payload,payload) FROM visible
         WHERE window_hidden=0 AND seq<?1 AND seq>?2 ORDER BY seq ASC LIMIT ?3"
    } else {
        "SELECT seq,offset,coalesce(window_payload,payload) FROM visible
         WHERE window_hidden=0 AND seq<?1 AND seq>?2 ORDER BY seq DESC LIMIT ?3"
    };
    let mut stmt = db.prepare(sql).map_err(invalid)?;
    let rows = stmt
        .query_map(params![before, lower, limit + 1], |r| {
            Ok(WindowRow {
                seq: r.get(0)?,
                offset: r.get(1)?,
                payload: r.get(2)?,
            })
        })
        .map_err(invalid)?;
    rows.map(|r| r.map_err(invalid)).collect()
}

fn linked_turns(db: &Connection, messages: &[Value]) -> Result<HashMap<String, Value>, StoreError> {
    let mut unique_ids: Vec<&str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for id in messages
        .iter()
        .filter_map(|message| message["turnId"].as_str())
    {
        if seen.insert(id) {
            unique_ids.push(id);
        }
    }
    let mut turns = HashMap::with_capacity(unique_ids.len());
    if unique_ids.is_empty() {
        return Ok(turns);
    }
    // Batch SELECT IN chunks (well below SQLite's 999-param limit) to replace N+1 queries with 1 query.
    for chunk in unique_ids.chunks(500) {
        let mut sql = String::from("SELECT id, payload FROM turns WHERE id IN (");
        for i in 0..chunk.len() {
            if i > 0 {
                sql.push(',');
            }
            sql.push('?');
        }
        sql.push(')');
        let mut stmt = db.prepare(&sql).map_err(invalid)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(chunk.iter().copied()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(invalid)?;
        for row in rows {
            let (id, raw) = row.map_err(invalid)?;
            turns.insert(id, decode(&raw)?);
        }
    }
    Ok(turns)
}

struct BuildRequest {
    directory: PathBuf,
    workspace: String,
    id: String,
    version: String,
    path: PathBuf,
    cancel: Arc<AtomicBool>,
    project: ProjectRecord,
}

type ActiveBuilds = Mutex<HashMap<PathBuf, (String, Arc<AtomicBool>)>>;
type BuildFailures = Mutex<VecDeque<(PathBuf, String, StoreError)>>;

struct RebuildGate {
    epoch: Mutex<u64>,
    cv: Condvar,
}

fn rebuild_gate() -> &'static RebuildGate {
    static GATE: OnceLock<RebuildGate> = OnceLock::new();
    GATE.get_or_init(|| RebuildGate {
        epoch: Mutex::new(0),
        cv: Condvar::new(),
    })
}

/// Generation bumped each time a background rebuild leaves the active set.
pub fn interaction_model_epoch() -> u64 {
    *rebuild_gate()
        .epoch
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

/// Block until a rebuild settles or `timeout` elapses. Returns immediately
/// when `seen` is already stale.
pub fn wait_for_interaction_model(seen: u64, timeout: Duration) {
    if timeout.is_zero() {
        return;
    }
    let gate = rebuild_gate();
    let epoch = gate.epoch.lock().unwrap_or_else(|error| error.into_inner());
    if *epoch != seen {
        return;
    }
    let _ = gate.cv.wait_timeout(epoch, timeout);
}

fn bump_interaction_epoch() {
    let gate = rebuild_gate();
    let mut epoch = gate.epoch.lock().unwrap_or_else(|error| error.into_inner());
    *epoch = epoch.wrapping_add(1);
    gate.cv.notify_all();
}

type PublishedCallback = Arc<dyn Fn(&str, &str) + Send + Sync>;

struct PublishedListener {
    id: u64,
    callback: PublishedCallback,
}

/// Removes one publish listener. Drop it to detach; the index thread must
/// not be asked to wait for another rebuild from inside the callback.
#[must_use = "dropping the subscription removes the listener immediately"]
pub struct InteractionModelSubscription {
    id: u64,
}

impl Drop for InteractionModelSubscription {
    fn drop(&mut self) {
        if let Some(listeners) = published_listeners().get() {
            listeners
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .retain(|listener| listener.id != self.id);
        }
    }
}

fn published_listeners() -> &'static OnceLock<Mutex<Vec<PublishedListener>>> {
    static LISTENERS: OnceLock<Mutex<Vec<PublishedListener>>> = OnceLock::new();
    &LISTENERS
}

fn next_listener_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Register a process-wide listener for a successfully published read model.
/// `callback(workspace_id, version)` runs on the index thread and must not
/// read or wait on the model: that would stall the publisher and can loop.
pub fn subscribe_interaction_model_published(
    listener: impl Fn(&str, &str) + Send + Sync + 'static,
) -> InteractionModelSubscription {
    let id = next_listener_id();
    published_listeners()
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .push(PublishedListener {
            id,
            callback: Arc::new(listener),
        });
    InteractionModelSubscription { id }
}

fn notify_interaction_model_published(workspace: &str, version: &str) {
    let Some(listeners) = published_listeners().get() else {
        return;
    };
    let callbacks: Vec<_> = listeners
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .map(|listener| Arc::clone(&listener.callback))
        .collect();
    for callback in callbacks {
        callback(workspace, version);
    }
}

fn schedule(reader: &InteractionReader<'_>) -> Result<(), StoreError> {
    static WORKER: OnceLock<Option<mpsc::SyncSender<BuildRequest>>> = OnceLock::new();
    static ACTIVE: OnceLock<ActiveBuilds> = OnceLock::new();
    static FAILURES: OnceLock<BuildFailures> = OnceLock::new();
    let failures = FAILURES.get_or_init(Mutex::default);
    if let Some((_, _, error)) = failures
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(path, version, _)| path == &reader.model && version == &reader.version)
    {
        return Err(*error);
    }
    let active = ACTIVE.get_or_init(Mutex::default);
    let worker = WORKER.get_or_init(|| {
        let (send, recv) = mpsc::sync_channel::<BuildRequest>(8);
        std::thread::Builder::new()
            .name("peer-interaction-index".to_owned())
            .spawn(move || {
                while let Ok(request) = recv.recv() {
                    let result = build(&request);
                    if let Err(error) = result
                        && !matches!(
                            error,
                            StoreError::VersionChanged
                                | StoreError::Cancelled
                                | StoreError::NotFound
                        )
                    {
                        crate::stderr_diagnostic(format_args!(
                            "{} store=interaction phase=build",
                            error.code()
                        ));
                    }
                    if let Err(
                        error @ (StoreError::HistoryCorrupt
                        | StoreError::HistoryMissing
                        | StoreError::StreamStateInvalid
                        | StoreError::StreamTargetMissing
                        | StoreError::HistoryLimit),
                    ) = result
                    {
                        let mut failures = failures.lock().unwrap_or_else(|e| e.into_inner());
                        failures.retain(|(path, _, _)| path != &request.path);
                        failures.push_front((request.path.clone(), request.version.clone(), error));
                        failures.truncate(16);
                    }
                    {
                        let mut active = active.lock().unwrap_or_else(|e| e.into_inner());
                        if active
                            .get(&request.path)
                            .is_some_and(|(_, cancel)| Arc::ptr_eq(cancel, &request.cancel))
                        {
                            active.remove(&request.path);
                        }
                    }
                    // Wake in-process readers before any host notification.
                    // Only a durable publish is broadcast, so a read of the
                    // published model does not schedule another build.
                    bump_interaction_epoch();
                    if result.is_ok() {
                        notify_interaction_model_published(&request.workspace, &request.version);
                    }
                }
            })
            .ok()?;
        Some(send)
    });
    let mut active = active.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((version, cancel)) = active.get(&reader.model) {
        if version == &reader.version {
            return Ok(());
        }
        cancel.store(true, Ordering::Release);
    }
    if let Some(worker) = worker {
        let cancel = Arc::new(AtomicBool::new(false));
        let request = BuildRequest {
            directory: reader
                .records
                .body
                .parent()
                .expect("conversation directory")
                .to_owned(),
            workspace: reader.workspace.to_owned(),
            id: reader.records.id.to_owned(),
            version: reader.version.clone(),
            path: reader.model.clone(),
            project: reader.project,
            cancel: Arc::clone(&cancel),
        };
        if worker.try_send(request).is_ok() {
            active.insert(reader.model.clone(), (reader.version.clone(), cancel));
        }
    }
    Ok(())
}

fn prefix_state(
    reader: &InteractionReader<'_>,
    old: &Published,
) -> Result<Option<Sha256>, StoreError> {
    let Some((file, before)) = files::open_logical(&reader.records.body, u64::MAX)? else {
        return Err(StoreError::VersionChanged);
    };
    let mut hash = Sha256::new();
    let copied =
        std::io::copy(&mut file.take(old.bytes), &mut hash).map_err(|_| StoreError::ReadFailed)?;
    reader.check()?;
    if Some(before) != reader.records.body_version || copied != old.bytes {
        return Err(StoreError::VersionChanged);
    }
    Ok((<[u8; 32]>::from(hash.clone().finalize()) == old.hash).then_some(hash))
}

/// A stream-only terminal patch must not discard a rebuild of the committed
/// body. Body, index, scope, and the excluded message id stay authoritative.
fn publish_check(reader: &InteractionReader<'_>) -> Result<(), StoreError> {
    match reader.check() {
        Ok(()) => Ok(()),
        Err(StoreError::VersionChanged) => committed_prefix_stable(reader),
        Err(error) => Err(error),
    }
}

fn committed_prefix_stable(reader: &InteractionReader<'_>) -> Result<(), StoreError> {
    if files::identity(&reader.records.index)? != reader.records.row.version
        || files::identity(&reader.records.body)? != reader.records.body_version
    {
        return Err(StoreError::VersionChanged);
    }
    #[cfg(windows)]
    {
        let keys = physical_sources(&reader.records)?;
        if keys[0] != reader.physical_sources[0] || keys[1] != reader.physical_sources[1] {
            return Err(StoreError::VersionChanged);
        }
    }
    for (path, identity) in &reader.scope {
        if files::identity(path)? != *identity {
            return Err(StoreError::VersionChanged);
        }
    }
    let marker =
        crate::conversation_records::read_marker(&reader.records.stream, reader.records.id)?;
    let excluded = marker.as_ref().and_then(|row| row["messageId"].as_str());
    if excluded != reader.records.excluded() {
        return Err(StoreError::VersionChanged);
    }
    Ok(())
}

fn build(request: &BuildRequest) -> Result<(), StoreError> {
    log::check_cancel(Some(&request.cancel))?;
    let store = ConversationStore {
        foreground: None,
        directory: request.directory.clone(),
    };
    let reader = store.interaction_reader(&request.workspace, &request.id, request.project)?;
    if reader.version != request.version {
        return Err(StoreError::VersionChanged);
    }
    let parent = reader.model.parent().ok_or(StoreError::InvalidInput)?;
    let directory = log::directory(parent)?;
    let candidate =
        tempfile::NamedTempFile::new_in(&directory).map_err(|_| StoreError::ReadFailed)?;
    #[cfg(not(windows))]
    let body_key = reader
        .records
        .body_version
        .as_ref()
        .map(|body| (body.dev, body.ino));
    #[cfg(windows)]
    let body_key = reader.physical_sources[1];
    let previous = open_model(&reader.model)
        .ok()
        .map(|(_, source)| source)
        .filter(|old| {
            !old.provisional
                && reader.records.marker.is_none()
                && old.body_key == body_key
                && old.scope_epoch == reader.scope_epoch
                && old.revision < reader.records.revision
                && reader
                    .records
                    .body_version
                    .as_ref()
                    .is_some_and(|body| body.size > old.bytes)
        });
    let mut hash = Sha256::new();
    let mut prefix = None;
    let mut window_tail = None;
    let mut seq = 0;
    let mut offset = 0;
    if let Some(previous) = previous
        && let Some(verified) = prefix_state(&reader, &previous)?
        && fs::copy(&reader.model, candidate.path()).is_ok()
        && open_model(candidate.path()).is_ok_and(|(_, found)| found.version == previous.version)
    {
        hash = verified;
        seq = previous.count;
        offset = previous.bytes;
        prefix = Some(AppendBoundary {
            version: previous.version,
            count: seq,
        });
        window_tail = previous.window_tail;
    }
    let mut db = Connection::open(candidate.path()).map_err(invalid)?;
    let tx = db.transaction().map_err(invalid)?;
    if prefix.is_some() {
        tx.execute("DELETE FROM source", []).map_err(invalid)?;
    } else {
        tx.execute_batch(
            "CREATE TABLE source(payload TEXT NOT NULL);
             CREATE TABLE visible(seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE,
               payload TEXT NOT NULL, summary INTEGER NOT NULL, turn_id TEXT, offset INTEGER NOT NULL,
               window_start INTEGER, window_payload TEXT, window_hidden INTEGER NOT NULL DEFAULT 0,
               directory_preview INTEGER NOT NULL);
             CREATE INDEX summary_head ON visible(seq) WHERE summary=1;
             CREATE INDEX preview_head ON visible(seq) WHERE directory_preview=1;
             CREATE INDEX visible_turn ON visible(turn_id);
             CREATE INDEX window_heads ON visible(seq) WHERE window_hidden=0;
             CREATE INDEX window_replacements ON visible(offset) WHERE window_payload IS NOT NULL;
             CREATE TABLE turns(id TEXT PRIMARY KEY, payload TEXT NOT NULL) WITHOUT ROWID;
             CREATE INDEX turn_clock ON turns(json_extract(payload,'$.createdAt') DESC,id DESC);
             CREATE TABLE deliveries(id TEXT PRIMARY KEY) WITHOUT ROWID;
             CREATE TABLE card_facts(seq INTEGER PRIMARY KEY, payload TEXT NOT NULL);",
        ).map_err(invalid)?;
    }
    let base_count = seq;
    let base_offset = offset;
    let mut delta_safe = prefix.is_some();
    {
        let mut visible = tx
            .prepare("INSERT INTO visible(seq,id,payload,summary,turn_id,offset,window_start,window_payload,directory_preview)
                      VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)")
            .map_err(invalid)?;
        let mut hide_head = tx
            .prepare("UPDATE visible SET window_hidden=1, window_payload=NULL WHERE seq=?1")
            .map_err(invalid)?;
        let mut turns = tx
            .prepare("INSERT OR REPLACE INTO turns VALUES(?1,?2)")
            .map_err(invalid)?;
        let mut old_turn = tx
            .prepare("SELECT 1 FROM visible WHERE turn_id=?1 AND seq<=?2")
            .map_err(invalid)?;
        let mut deliveries = tx
            .prepare("INSERT OR IGNORE INTO deliveries VALUES(?1)")
            .map_err(invalid)?;
        let mut cards = tx
            .prepare("INSERT INTO card_facts VALUES(?1,?2)")
            .map_err(invalid)?;
        let mut project = |line: &[u8], row: Option<Value>, committed| {
            let start = offset;
            hash.update(line);
            offset += line.len() as u64;
            if row.is_some() {
                seq += 1;
            }
            if seq.is_multiple_of(128) {
                publish_check(&reader)?;
            }
            if let Some(row) = row.filter(|_| committed) {
                if let Some(input) = message_id(&row)?.strip_prefix("input-") {
                    deliveries.execute([input]).map_err(invalid)?;
                }
                let record = (reader.project)(&reader.root, reader.workspace, row);
                if let Some(mut message) = record.visible {
                    let payload = encode(&message)?;
                    let previous_head =
                        advance_run(&mut window_tail, record.window_group, seq, start, &message)?;
                    let mut window_payload = None;
                    if let Some(head) = previous_head {
                        hide_head.execute([head]).map_err(invalid)?;
                        let run = window_tail.as_ref().ok_or(StoreError::HistoryCorrupt)?;
                        run.annotate(&mut message);
                        window_payload = Some(encode(&message)?);
                    }
                    visible
                        .execute(params![
                            seq,
                            message_id(&message)?,
                            payload,
                            record.summary,
                            message["turnId"].as_str(),
                            start,
                            window_tail.as_ref().map(|run| run.first_seq),
                            window_payload,
                            record.directory_preview,
                        ])
                        .map_err(invalid)?;
                } else if record.window_break {
                    window_tail = None;
                }
                if let Some(turn) = record.turn {
                    let id = message_id(&turn)?;
                    if delta_safe && old_turn.exists(params![id, base_count]).map_err(invalid)? {
                        delta_safe = false;
                    }
                    turns
                        .execute(params![id, encode(&turn)?])
                        .map_err(invalid)?;
                }
                if let Some(fact) = record.card_fact {
                    cards
                        .execute(params![seq, encode(&fact)?])
                        .map_err(invalid)?;
                }
            }
            Ok(())
        };
        if let Some(_prefix) = &prefix {
            let observed =
                log::scan_records_from(&reader.records.body, base_offset, None, |line, row| {
                    if let Some(record) = &row {
                        message_id(record)?;
                    }
                    project(line, row, true)
                })?;
            if observed != reader.records.body_version {
                return Err(StoreError::VersionChanged);
            }
        } else {
            reader.records.scan(Some(&request.cancel), project)?;
        }
    }
    let count = seq;
    verify_count(&reader.records, count)?;
    let source = Published {
        schema: MODEL_SCHEMA,
        version: reader.version.clone(),
        projection_version: reader.projection_version.clone(),
        scope_epoch: reader.scope_epoch.clone(),
        provisional: reader.records.stream_version.is_some(),
        revision: reader.records.revision,
        body_key,
        bytes: offset,
        count,
        hash: hash.finalize().into(),
        previous: prefix.filter(|_| delta_safe),
        window_tail,
        excluded: reader.records.excluded().map(str::to_owned),
    };
    let data = serde_json::to_string(&source).map_err(|_| StoreError::HistoryCorrupt)?;
    tx.execute("INSERT INTO source VALUES(?1)", [data])
        .map_err(invalid)?;
    tx.commit().map_err(invalid)?;
    db.close().map_err(|(_, err)| invalid(err))?;
    candidate
        .as_file()
        .sync_all()
        .map_err(|_| StoreError::ReadFailed)?;
    publish_check(&reader)?;
    log::check_cancel(Some(&request.cancel))?;
    candidate
        .persist(&reader.model)
        .map_err(|_| StoreError::ReadFailed)?;
    crate::platform::sync_dir(&directory).map_err(|_| StoreError::ReadFailed)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        collections::HashSet,
        io::Write,
        sync::{Arc, Mutex},
        time::Duration,
    };

    fn read(
        reader: &InteractionReader<'_>,
        limit: usize,
        before: Option<&str>,
        scope_key: &str,
        source_version: Option<&str>,
        delta_cursor: Option<&str>,
    ) -> Result<InteractionWindow, StoreError> {
        reader.window(InteractionQuery {
            limit,
            before,
            scope_key,
            source_version,
            delta_cursor,
            accept_fragments: false,
            verify_on_miss: false,
        })
    }

    struct Fixture {
        home: tempfile::TempDir,
        dir: PathBuf,
    }

    fn project(_: &Path, _: &str, row: Value) -> InteractionRecord {
        if row["kind"] == "agent_turn" {
            return InteractionRecord {
                turn: Some(json!({"id": row["id"], "publicUpdates": row["publicUpdates"]})),
                window_break: row["windowBreak"] == true,
                ..Default::default()
            };
        }
        InteractionRecord {
            window_group: row["windowGroup"].as_str().map(str::to_owned),
            visible: Some(row),
            summary: true,
            ..Default::default()
        }
    }

    #[test]
    fn representative_changes_refresh_old_windows_and_keep_legacy_cursors() {
        let fixture = Fixture::new();
        let append = |message: Value, count| {
            let mut file = fs::OpenOptions::new()
                .append(true)
                .open(fixture.dir.join("bot.jsonl"))
                .unwrap();
            writeln!(file, "{message}").unwrap();
            drop(file);
            fixture.metadata(count, count);
        };
        let failure =
            |id| json!({"id": id, "windowGroup": "input-1/code", "content": id, "createdAt": id});
        append(failure("failure-a"), 3);
        let reader = fixture.reader();
        fixture.ready(&reader);
        let first = read(&reader, 5, None, "latest", None, None).unwrap();
        assert!(first.messages[2]["meta"].is_null());

        append(failure("failure-b"), 4);
        let reader = fixture.reader();
        let cold = reader
            .compatibility_window(
                5,
                None,
                "latest".into(),
                InteractionChange::Window,
                false,
                source_bytes(&first.source_version),
            )
            .unwrap();
        assert_eq!(cold.change, InteractionChange::Refresh);
        fixture.ready(&reader);
        let second = read(
            &reader,
            5,
            None,
            "latest",
            Some(&first.source_version),
            None,
        )
        .unwrap();
        assert_eq!(second.change, InteractionChange::Refresh);
        assert_eq!(second.messages, cold.messages);
        assert_eq!(second.messages[2]["id"], "failure-b");
        assert_eq!(
            second.messages[2]["meta"]["collapsedDuplicates"],
            json!({
                "count": 2, "firstId":"failure-a", "firstAt":"failure-a", "lastAt":"failure-b"
            })
        );
        let original = reader
            .content_fragment("failure-a", None, None, 0)
            .unwrap()
            .unwrap();
        assert_eq!(original["text"], "failure-a");
        for id in ["failure-a", "failure-b"] {
            let page = read(&reader, 1, Some(id), "before", None, None).unwrap();
            let compat = reader
                .compatibility_window(
                    1,
                    Some(id),
                    "before".into(),
                    InteractionChange::Window,
                    true,
                    None,
                )
                .unwrap();
            assert_eq!(page.messages, compat.messages);
            assert_eq!(page.messages[0]["id"], "reply-2");
            assert!(page.has_more && compat.has_more);
        }

        append(
            json!({"id":"real-attempt", "kind":"agent_turn", "windowBreak":true}),
            5,
        );
        append(failure("failure-c"), 6);
        append(json!({"id":"reply-final","content":"done"}), 7);
        let reader = fixture.reader();
        fixture.ready(&reader);
        let delta = read(
            &reader,
            5,
            None,
            "latest",
            Some(&second.source_version),
            None,
        )
        .unwrap();
        assert!(matches!(delta.change, InteractionChange::Delta { .. }));
        assert_eq!(
            delta
                .messages
                .iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["failure-c", "reply-final"]
        );
        assert!(delta.messages[0]["meta"].is_null());
        let missed = read(
            &reader,
            5,
            None,
            "latest",
            Some(&first.source_version),
            None,
        )
        .unwrap();
        assert_eq!(missed.change, InteractionChange::Refresh);
        assert_eq!(missed.messages[2]["id"], "failure-b");
    }

    impl Fixture {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path().join("conversations");
            fs::create_dir(&dir).unwrap();
            let result = Self { home, dir };
            result.replace(&["input-1", "reply-2"], 2);
            result
        }

        fn store(&self) -> ConversationStore {
            ConversationStore::new(self.home.path())
        }

        fn reader(&self) -> InteractionReader<'_> {
            self.store()
                .interaction_reader("workspace", "bot", project)
                .unwrap()
        }

        fn metadata(&self, count: usize, revision: usize) {
            let mut replacement = tempfile::NamedTempFile::new_in(&self.dir).unwrap();
            writeln!(
                &mut replacement,
                "{}",
                json!({
                    "id":"bot", "contentRevision":revision, "messageCount":count,
                })
            )
            .unwrap();
            replacement.persist(self.dir.join("index.jsonl")).unwrap();
        }

        fn replace(&self, ids: &[&str], revision: usize) {
            let mut body = tempfile::NamedTempFile::new_in(&self.dir).unwrap();
            for id in ids {
                writeln!(&mut body, "{}", json!({"id":id,"content":id})).unwrap();
            }
            body.persist(self.dir.join("bot.jsonl")).unwrap();
            self.metadata(ids.len(), revision);
        }

        fn append(&self, id: &str, count: usize) {
            self.append_content(id, id, count);
        }

        fn append_content(&self, id: &str, content: &str, count: usize) {
            let mut body = fs::OpenOptions::new()
                .append(true)
                .open(self.dir.join("bot.jsonl"))
                .unwrap();
            writeln!(&mut body, "{}", json!({"id":id,"content":content})).unwrap();
            self.metadata(count, count);
        }

        fn ready(&self, reader: &InteractionReader<'_>) {
            for _ in 0..500 {
                match reader.checked_model() {
                    Ok(_) => return,
                    Err(StoreError::ReadModelRebuilding) => {
                        std::thread::sleep(Duration::from_millis(4))
                    }
                    Err(error) => panic!("read model: {error}"),
                }
            }
            panic!("model failed to publish in {}", self.home.path().display());
        }
    }

    #[test]
    fn missing_and_corrupt_projection_recover_with_a_verified_canonical_window() {
        let fixture = Fixture::new();
        let reader = fixture.reader();
        let tail = read(&reader, 1, None, "latest", None, None).unwrap();
        assert_eq!(tail.messages[0]["id"], "reply-2");
        assert!(tail.has_more);
        fixture.ready(&reader);
        let unchanged = read(&reader, 1, None, "latest", Some(&tail.source_version), None).unwrap();
        assert_eq!(unchanged.change, InteractionChange::Unchanged);
        assert!(unchanged.messages.is_empty());
        let before = read(
            &reader,
            1,
            Some("reply-2"),
            "before",
            Some(&tail.source_version),
            None,
        )
        .unwrap();
        assert_eq!(before.change, InteractionChange::Refresh);
        assert_eq!(before.messages[0]["id"], "input-1");
        let candidates = HashSet::from(["missing", "1"]);
        assert_eq!(
            reader.delivered(&candidates, true).unwrap(),
            HashSet::from(["1".to_owned()])
        );

        let mut corrupt = tempfile::NamedTempFile::new_in(reader.model.parent().unwrap()).unwrap();
        corrupt.write_all(b"not a sqlite database").unwrap();
        corrupt.persist(&reader.model).unwrap();
        assert_eq!(
            read(&reader, 1, None, "latest", None, None)
                .unwrap()
                .messages[0]["id"],
            "reply-2"
        );
        fixture.ready(&reader);
        assert!(open_model(&reader.model).is_ok());
    }

    #[test]
    fn verified_append_continues_in_order_and_rewrites_replace_the_window() {
        let fixture = Fixture::new();
        let reader = fixture.reader();
        fixture.ready(&reader);
        let base = read(&reader, 1, None, "latest", None, None).unwrap();
        fixture.append("reply-3", 3);
        fixture.append("reply-4", 4);
        assert!(matches!(reader.check(), Err(StoreError::VersionChanged)));
        let reader = fixture.reader();
        fixture.ready(&reader);
        let first = read(&reader, 1, None, "latest", Some(&base.source_version), None).unwrap();
        let InteractionChange::Delta {
            continuation: Some(cursor),
            ..
        } = &first.change
        else {
            panic!("expected bounded delta, got {:?}", first.change);
        };
        assert_eq!(first.messages[0]["id"], "reply-3");
        let second = read(
            &reader,
            1,
            None,
            "latest",
            Some(&base.source_version),
            Some(cursor),
        )
        .unwrap();
        assert!(matches!(
            second.change,
            InteractionChange::Delta {
                continuation: None,
                ..
            }
        ));
        assert_eq!(second.messages[0]["id"], "reply-4");
        assert!(!second.has_more);

        fixture.replace(&["input-1", "reply-2", "reply-3", "reply-9"], 4);
        let reader = fixture.reader();
        let refresh = read(
            &reader,
            1,
            None,
            "latest",
            Some(&second.source_version),
            None,
        )
        .unwrap();
        assert_eq!(refresh.change, InteractionChange::Refresh);
        assert_ne!(refresh.source_version, second.source_version);
        assert_eq!(refresh.messages[0]["id"], "reply-9");
    }

    #[test]
    fn bounded_tail_during_rebuild_keeps_continuous_history_and_detects_replacement() {
        let fixture = Fixture::new();
        let reader = fixture.reader();
        fixture.ready(&reader);
        let first = read(&reader, 1, None, "latest", None, None).unwrap();
        fs::remove_file(&reader.model).unwrap();
        fixture.append("reply-3", 3);
        let reader = fixture.reader();
        let append = read(
            &reader,
            1,
            None,
            "latest",
            Some(&first.source_version),
            None,
        )
        .unwrap();
        assert_eq!(append.change, InteractionChange::Window);
        assert_eq!(append.messages[0]["id"], "reply-3");

        fixture.replace(&["input-rewritten", "reply-2", "reply-3"], 4);
        let reader = fixture.reader();
        let replacement = read(
            &reader,
            1,
            None,
            "latest",
            Some(&append.source_version),
            None,
        )
        .unwrap();
        assert_eq!(replacement.change, InteractionChange::Refresh);
        assert_eq!(replacement.messages[0]["id"], "reply-3");
    }

    #[test]
    fn provisional_and_damaged_sources_never_match_an_old_window() {
        let fixture = Fixture::new();
        let reader = fixture.reader();
        fixture.ready(&reader);
        let old = read(&reader, 2, None, "latest", None, None).unwrap();
        let marker = fixture.dir.join("bot.stream.json");
        fs::write(
            &marker,
            br#"{"version":1,"conversationId":"bot","messageId":"reply-2","patch":{}}"#,
        )
        .unwrap();
        let reader = fixture.reader();
        assert!(matches!(
            read(&reader, 2, None, "latest", Some(&old.source_version), None),
            Err(StoreError::ReadModelRebuilding)
        ));
        fixture.ready(&reader);
        let refresh = read(&reader, 2, None, "latest", Some(&old.source_version), None).unwrap();
        assert_eq!(refresh.change, InteractionChange::Refresh);
        assert_eq!(refresh.messages.len(), 1);
        assert_eq!(refresh.messages[0]["id"], "input-1");

        fs::remove_file(marker).unwrap();
        fs::write(fixture.dir.join("bot.jsonl"), b"{\"id\":\"input-1\"}").unwrap();
        assert!(matches!(
            read(&fixture.reader(), 2, None, "latest", None, None),
            Err(StoreError::HistoryCorrupt)
        ));
        fs::write(fixture.dir.join("bot.jsonl"), b"{\"id\":\"input-1\"}\n").unwrap();
        assert!(matches!(
            read(&fixture.reader(), 2, None, "latest", None, None),
            Err(StoreError::HistoryMissing)
        ));
        fs::write(fixture.dir.join("index.jsonl"), b"{\"id\":").unwrap();
        assert!(matches!(
            fixture
                .store()
                .interaction_reader("workspace", "bot", project),
            Err(StoreError::HistoryCorrupt)
        ));
    }

    #[test]
    fn exact_compatibility_reads_an_anchor_outside_the_bounded_tail() {
        let fixture = Fixture::new();
        let mut file = fs::File::create(fixture.dir.join("bot.jsonl")).unwrap();
        for row in [
            json!({"id":"first","content":"older"}),
            json!({"id":"anchor","content":"cutoff"}),
            json!({"id":"private","kind":"agent_turn","rounds":"p".repeat(TAIL_BYTES as usize)}),
            json!({"id":"recent","content":"newer"}),
        ] {
            writeln!(&mut file, "{row}").unwrap();
        }
        drop(file);
        fixture.metadata(4, 4);
        let reader = fixture.reader();
        let page = reader
            .compatibility_window(
                1,
                Some("anchor"),
                "before".into(),
                InteractionChange::Window,
                false,
                None,
            )
            .unwrap();
        assert_eq!(page.messages[0]["id"], "first");
    }

    #[test]
    fn recent_visible_pages_match_before_and_after_index_publication() {
        let fixture = Fixture::new();
        fixture.append_content("large", &"旧历史".repeat(TAIL_BYTES as usize / 8), 3);
        fixture.append("latest", 4);
        let project = |row: &Value| {
            row["content"]
                .as_str()
                .filter(|text| text.len() <= 320)
                .map(str::to_owned)
        };
        let reader = fixture.reader();
        assert_eq!(
            reader.recent_visible(2, None, project).unwrap(),
            (
                vec![(2, "reply-2".to_owned()), (4, "latest".to_owned())],
                true
            ),
        );
        assert_eq!(
            reader.recent_visible(2, Some(2), project).unwrap(),
            (vec![(1, "input-1".to_owned())], false),
        );
        fixture.ready(&reader);
        assert_eq!(
            reader.recent_visible(2, None, project).unwrap(),
            (
                vec![(2, "reply-2".to_owned()), (4, "latest".to_owned())],
                true
            ),
        );
        fs::write(
            fixture.dir.join("bot.stream.json"),
            br#"{"version":1,"conversationId":"bot","messageId":"latest","patch":{}}"#,
        )
        .unwrap();
        assert_eq!(
            fixture.reader().recent_visible(2, None, project).unwrap(),
            (
                vec![(1, "input-1".to_owned()), (2, "reply-2".to_owned())],
                false
            ),
        );
    }

    #[test]
    fn an_older_index_updated_after_a_large_body_can_publish_a_tail() {
        let fixture = Fixture::new();
        let index = fixture.dir.join("index.jsonl");
        let mut body = tempfile::NamedTempFile::new_in(&fixture.dir).unwrap();
        writeln!(
            body,
            "{}",
            json!({"id":"bulk","content":"z".repeat(TAIL_BYTES as usize)})
        )
        .unwrap();
        writeln!(body, "{}", json!({"id":"last","content":"indexed"})).unwrap();
        drop(body.persist(fixture.dir.join("bot.jsonl")).unwrap());
        // Preserve the existing file's creation time while updating the index.
        fs::write(
            index,
            format!(
                "{}\n",
                json!({"id":"bot","contentRevision":3,"messageCount":2})
            ),
        )
        .unwrap();
        let tail = fixture.reader().tail().unwrap();
        assert!(!tail.complete);
        assert_eq!(tail.rows.last().unwrap().1, "last");
    }

    #[test]
    fn a_large_body_ahead_of_its_index_cannot_publish_a_tail() {
        let fixture = Fixture::new();
        let mut file = fs::File::create(fixture.dir.join("bot.jsonl")).unwrap();
        writeln!(
            &mut file,
            "{}",
            json!({"id":"old", "content":"x".repeat(TAIL_BYTES as usize)})
        )
        .unwrap();
        writeln!(
            &mut file,
            "{}",
            json!({"id":"indexed", "content":"last proven row"})
        )
        .unwrap();
        drop(file);
        fixture.metadata(2, 2);
        std::thread::sleep(Duration::from_millis(20));
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(fixture.dir.join("bot.jsonl"))
            .unwrap();
        writeln!(
            &mut file,
            "{}",
            json!({"id":"unindexed", "content":"new row"})
        )
        .unwrap();
        drop(file);
        assert!(matches!(
            read(&fixture.reader(), 1, None, "latest", None, None),
            Err(StoreError::ReadModelRebuilding | StoreError::VersionChanged)
        ));
    }

    #[test]
    fn cancelled_build_cannot_replace_the_published_snapshot() {
        let fixture = Fixture::new();
        let reader = fixture.reader();
        fixture.ready(&reader);
        let bytes = fs::read(&reader.model).unwrap();
        let request = BuildRequest {
            directory: fixture.dir.clone(),
            workspace: "workspace".into(),
            id: "bot".into(),
            version: reader.version.clone(),
            path: reader.model.clone(),
            cancel: Arc::new(AtomicBool::new(true)),
            project,
        };
        assert!(matches!(build(&request), Err(StoreError::Cancelled)));
        assert_eq!(fs::read(&reader.model).unwrap(), bytes);
    }

    #[test]
    fn publish_notifies_once_and_a_stable_reread_does_not_rebuild() {
        let fixture = Fixture::new();
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let slot = Arc::clone(&seen);
        let _subscription = subscribe_interaction_model_published(move |workspace, version| {
            if workspace == "workspace" {
                slot.lock().unwrap().push(version.to_owned());
            }
        });
        let reader = fixture.reader();
        fixture.ready(&reader);
        let version = reader.version.clone();
        let count = |seen: &Vec<String>| seen.iter().filter(|item| *item == &version).count();
        for _ in 0..50 {
            if count(&seen.lock().unwrap()) == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        assert_eq!(
            count(&seen.lock().unwrap()),
            1,
            "{:?}",
            seen.lock().unwrap()
        );
        read(&reader, 2, None, "latest", None, None).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(count(&seen.lock().unwrap()), 1);
    }

    #[test]
    fn streaming_marker_publishes_the_committed_prefix_and_does_not_stick() {
        let fixture = Fixture::new();
        fixture.append_content("bulk", &"z".repeat(TAIL_BYTES as usize), 3);
        let reader = fixture.reader();
        fixture.ready(&reader);
        let marker = fixture.dir.join("bot.stream.json");
        let write_marker = |patch: &str| {
            fs::write(
                &marker,
                format!(
                    r#"{{"version":1,"conversationId":"bot","messageId":"reply-2","patch":{{"content":"{patch}"}}}}"#
                ),
            )
            .unwrap();
        };
        write_marker("partial");
        let reader = fixture.reader();
        fixture.ready(&reader);
        let page = read(&reader, 4, None, "latest", None, None).unwrap();
        assert_eq!(page.messages[0]["id"], "input-1");
        let delivered = reader
            .delivered(&HashSet::from(["1"]), false)
            .expect("delivery index");
        assert!(delivered.contains("1"));

        write_marker("later-token");
        let reader = fixture.reader();
        let again = read(&reader, 4, None, "latest", None, None)
            .expect("a marker patch must not stick in ReadModelRebuilding");
        assert_eq!(again.messages[0]["id"], "input-1");

        fixture.append_content("user-9", "sent while streaming", 4);
        let reader = fixture.reader();
        fixture.ready(&reader);
        let after = read(&reader, 4, None, "latest", None, None).unwrap();
        assert!(
            after
                .messages
                .iter()
                .any(|message| message["id"] == "input-1")
        );
    }

    #[test]
    fn linked_turns_batches_across_chunk_boundary() {
        let db = Connection::open_in_memory().expect("in-memory sqlite");
        db.execute_batch("CREATE TABLE turns (id TEXT PRIMARY KEY, payload TEXT NOT NULL);")
            .expect("schema");
        let total = 650usize;
        {
            let mut stmt = db
                .prepare("INSERT INTO turns (id, payload) VALUES (?1, ?2)")
                .expect("prepare");
            for i in 0..total {
                let id = format!("turn-{i}");
                let payload = serde_json::json!({ "id": id, "seq": i }).to_string();
                stmt.execute(rusqlite::params![id, payload])
                    .expect("insert");
            }
        }
        // Empty input returns empty map without querying.
        assert!(linked_turns(&db, &[]).expect("empty").is_empty());

        // Include duplicates, missing IDs, and >500 unique IDs to exercise multi-chunk IN (...) batching.
        let mut messages: Vec<Value> = (0..total)
            .map(|i| serde_json::json!({ "id": format!("msg-{i}"), "turnId": format!("turn-{i}") }))
            .collect();
        messages.push(serde_json::json!({ "id": "dup", "turnId": "turn-0" }));
        messages.push(serde_json::json!({ "id": "missing", "turnId": "turn-missing" }));
        messages.push(serde_json::json!({ "id": "no-turn" }));

        let resolved = linked_turns(&db, &messages).expect("batched linked_turns");
        assert_eq!(resolved.len(), total);
        for i in [0usize, 1, 499, 500, 501, total - 1] {
            let key = format!("turn-{i}");
            assert_eq!(resolved[&key]["seq"], i);
        }
        assert!(!resolved.contains_key("turn-missing"));
    }
}
