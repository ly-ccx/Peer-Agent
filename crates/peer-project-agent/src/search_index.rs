//! Unified Project Agent full-text search index across bots, visible messages,
//! delegated task titles, and active memories (`SQLite FTS5` trigram + short-term `LIKE`).
//!
//! Matches `packages/runtime-node/src/project-agent/conversation-search-index.mjs`.

use crate::{ProjectError, directory::is_visible_bot_message, memory::MemoryItem};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::Path,
    sync::Arc,
};

const DEFAULT_LIMIT: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSearchDocument {
    pub id: String,
    pub kind: String,
    pub workspace_id: String,
    pub title: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_id: Option<String>,
    pub updated_at: String,
}

pub type ConversationSearchHit = ConversationSearchDocument;

fn valid_kind(kind: &str) -> bool {
    matches!(kind, "bot" | "message" | "task" | "memory")
}

fn clip(raw: &str, max_chars: usize) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (idx, ch) in collapsed.chars().enumerate() {
        if idx >= max_chars {
            break;
        }
        out.push(ch);
    }
    out
}

fn message_text(msg: &Value) -> &str {
    msg["content"]
        .as_str()
        .or_else(|| msg["text"].as_str())
        .unwrap_or("")
}

/// Collect canonical search documents from bots, visible messages, delegated tasks, and memories.
/// Mirrors `conversation-search-index.mjs#collectConversationSearchDocuments`.
pub fn collect_conversation_search_documents(
    bots: &[Value],
    messages: &[(&str, &Value)],
    tasks: &[Value],
    memories: &[MemoryItem],
) -> Vec<ConversationSearchDocument> {
    let mut docs = Vec::new();
    for bot in bots {
        let Some(ws_id) = bot["workspaceId"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let title = bot["profile"]["displayName"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(ws_id)
            .to_owned();
        let text = bot["preview"].as_str().unwrap_or("").to_owned();
        let updated_at = bot["lastActiveAt"].as_str().unwrap_or("").to_owned();
        docs.push(ConversationSearchDocument {
            id: format!("bot:{ws_id}"),
            kind: "bot".into(),
            workspace_id: ws_id.to_owned(),
            title,
            text,
            message_id: None,
            session_id: None,
            memory_id: None,
            updated_at,
        });
    }
    for &(ws_id, message) in messages {
        let Some(msg_id) = message["id"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        if ws_id.is_empty() || !is_visible_bot_message(message) {
            continue;
        }
        let text = message_text(message).trim();
        if text.is_empty() {
            continue;
        }
        docs.push(ConversationSearchDocument {
            id: format!("message:{ws_id}:{msg_id}"),
            kind: "message".into(),
            workspace_id: ws_id.to_owned(),
            title: clip(text, 80),
            text: text.to_owned(),
            message_id: Some(msg_id.to_owned()),
            session_id: None,
            memory_id: None,
            updated_at: message["createdAt"].as_str().unwrap_or("").to_owned(),
        });
    }
    for task in tasks {
        let ws_id = task["workspaceId"].as_str().unwrap_or("");
        let sid = task["sessionId"].as_str().unwrap_or("");
        let title = task["title"].as_str().unwrap_or("").trim();
        if ws_id.is_empty() || sid.is_empty() || title.is_empty() {
            continue;
        }
        docs.push(ConversationSearchDocument {
            id: format!("task:{ws_id}:{sid}"),
            kind: "task".into(),
            workspace_id: ws_id.to_owned(),
            title: title.to_owned(),
            text: title.to_owned(),
            message_id: None,
            session_id: Some(sid.to_owned()),
            memory_id: None,
            updated_at: task["updatedAt"].as_str().unwrap_or("").to_owned(),
        });
    }
    for mem in memories {
        if !mem.status.is_empty() && mem.status != "active" {
            continue;
        }
        let text = mem.text.trim();
        if mem.id.is_empty() || text.is_empty() {
            continue;
        }
        docs.push(ConversationSearchDocument {
            id: format!("memory:{}", mem.id),
            kind: "memory".into(),
            workspace_id: mem.workspace_id.clone().unwrap_or_default(),
            title: clip(text, 80),
            text: text.to_owned(),
            message_id: None,
            session_id: None,
            memory_id: Some(mem.id.clone()),
            updated_at: if mem.updated_at.is_empty() {
                mem.created_at.clone()
            } else {
                mem.updated_at.clone()
            },
        });
    }
    docs
}

fn score_doc(doc: &ConversationSearchDocument, needle: &str) -> i32 {
    if needle.is_empty() {
        return 0;
    }
    let title_lower = doc.title.to_lowercase();
    if title_lower == needle {
        return 300;
    }
    if title_lower.starts_with(needle) {
        return 200;
    }
    if title_lower.contains(needle) {
        return 100;
    }
    if doc.text.to_lowercase().contains(needle) {
        return 50;
    }
    -1
}

fn fts_phrase(term: &str) -> String {
    format!("\"{}\"", term.replace('"', "\"\""))
}

fn like_pattern(term: &str) -> String {
    let escaped = term
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

fn indexable(doc: &ConversationSearchDocument) -> bool {
    !doc.id.trim().is_empty() && valid_kind(&doc.kind)
}

fn sql_error(error: rusqlite::Error) -> ProjectError {
    ProjectError::new("SQLITE_ERROR", error.to_string())
}

/// An immutable, last-wins view of one source. Sharing its Arc certifies that
/// source verification did not produce a new revision.
pub(crate) struct SearchPartition {
    docs: BTreeMap<String, ConversationSearchDocument>,
    bytes: usize,
}

impl SearchPartition {
    pub(crate) fn new(docs: Vec<ConversationSearchDocument>) -> Arc<Self> {
        let docs: BTreeMap<_, _> = docs
            .into_iter()
            .filter(indexable)
            .map(|doc| (doc.id.trim().to_owned(), doc))
            .collect();
        let bytes = 256
            + docs
                .iter()
                .map(|(id, doc)| {
                    // Include the B-tree entries, SQLite's document copy and an
                    // allowance for the FTS token pages.
                    512 + id.len()
                        + 4 * (doc.id.len()
                            + doc.kind.len()
                            + doc.workspace_id.len()
                            + doc.title.len()
                            + doc.text.len()
                            + doc.updated_at.len()
                            + doc.message_id.as_deref().unwrap_or_default().len()
                            + doc.session_id.as_deref().unwrap_or_default().len()
                            + doc.memory_id.as_deref().unwrap_or_default().len())
                })
                .sum::<usize>();
        Arc::new(Self { docs, bytes })
    }

    pub(crate) fn workspace_id(&self) -> Option<&str> {
        self.docs
            .values()
            .next()
            .map(|doc| doc.workspace_id.as_str())
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }
}

type Partitions = Vec<(String, Arc<SearchPartition>)>;

#[derive(Default)]
pub(crate) struct PartitionedSearchIndex {
    indexed: Option<(Partitions, ConversationSearchIndex)>,
    #[cfg(test)]
    pub(crate) rebuilds: usize,
    #[cfg(test)]
    pub(crate) last_delta: (usize, usize),
}

impl PartitionedSearchIndex {
    pub(crate) fn search(
        &mut self,
        parts: Partitions,
        query: &str,
        workspace: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ConversationSearchHit>, ProjectError> {
        self.search_kinds(parts, query, workspace, None, limit)
    }
    pub(crate) fn search_kinds(
        &mut self,
        parts: Partitions,
        query: &str,
        workspace: Option<&str>,
        kinds: Option<&[&str]>,
        limit: usize,
    ) -> Result<Vec<ConversationSearchHit>, ProjectError> {
        const MAX_INDEX_BYTES: usize = 64 * 1024 * 1024;
        let previous = self.indexed.take();
        let index = match previous {
            Some((old, index)) => {
                // Comparing source identities is the only corpus work on a warm query.
                if old.len() == parts.len()
                    && old.iter().zip(&parts).all(|((old_key, old), (key, part))| {
                        old_key == key && Arc::ptr_eq(old, part)
                    })
                {
                    self.indexed = Some((old, index));
                    return self
                        .indexed
                        .as_ref()
                        .expect("restored index")
                        .1
                        .search(query, workspace, kinds, limit);
                }
                if self.update(&index, &old, &parts)? {
                    index
                } else {
                    self.rebuild(&parts)?
                }
            }
            None => self.rebuild(&parts)?,
        };
        let hits = index.search(query, workspace, kinds, limit)?;
        if parts.iter().map(|(_, part)| part.bytes).sum::<usize>() <= MAX_INDEX_BYTES
            && index
                .sqlite_bytes()
                .is_ok_and(|bytes| bytes <= MAX_INDEX_BYTES)
        {
            self.indexed = Some((parts, index));
        }
        Ok(hits)
    }

    fn rebuild(&mut self, parts: &Partitions) -> Result<ConversationSearchIndex, ProjectError> {
        let index = ConversationSearchIndex::open_in_memory()?;
        index.rebuild_from(parts.iter().flat_map(|(_, part)| part.docs.values()))?;
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }
        Ok(index)
    }

    fn update(
        &mut self,
        index: &ConversationSearchIndex,
        old: &Partitions,
        new: &Partitions,
    ) -> Result<bool, ProjectError> {
        let old_by_key: HashMap<_, _> = old.iter().map(|(key, part)| (key, part)).collect();
        let new_by_key: HashMap<_, _> = new.iter().map(|(key, part)| (key, part)).collect();
        // Last-wins depends on relative order when an ID can occur in several
        // partitions. A reorder of existing sources is uncommon and rebuilds.
        if !old
            .iter()
            .filter(|(key, _)| new_by_key.contains_key(key))
            .map(|(key, _)| key)
            .eq(new
                .iter()
                .filter(|(key, _)| old_by_key.contains_key(key))
                .map(|(key, _)| key))
        {
            return Ok(false);
        }
        let mut candidates = HashSet::new();
        for (key, part) in old {
            match new_by_key.get(key) {
                Some(next) if Arc::ptr_eq(part, next) => {}
                Some(next) => {
                    candidates.extend(part.docs.iter().filter_map(|(id, doc)| {
                        (next.docs.get(id) != Some(doc)).then_some(id.as_str())
                    }));
                    candidates.extend(
                        next.docs
                            .keys()
                            .filter_map(|id| (!part.docs.contains_key(id)).then_some(id.as_str())),
                    );
                }
                None => candidates.extend(part.docs.keys().map(String::as_str)),
            }
        }
        for (key, part) in new {
            if !old_by_key.contains_key(key) {
                candidates.extend(part.docs.keys().map(String::as_str));
            }
        }

        let total = new
            .iter()
            .map(|(_, part)| part.docs.len())
            .sum::<usize>()
            .max(old.iter().map(|(_, part)| part.docs.len()).sum());
        if candidates.len() > (total * 3 / 10).max(1) {
            return Ok(false);
        }
        let mut removed = Vec::new();
        let mut upserted = Vec::new();
        for id in candidates {
            let before = old.iter().rev().find_map(|(_, part)| part.docs.get(id));
            let after = new.iter().rev().find_map(|(_, part)| part.docs.get(id));
            if before != after {
                match after {
                    Some(doc) => upserted.push(doc),
                    None => removed.push(id),
                }
            }
        }
        if !removed.is_empty() || !upserted.is_empty() {
            index.apply_delta(removed.iter().copied(), upserted.iter().copied())?;
        }
        #[cfg(test)]
        {
            self.last_delta = (removed.len(), upserted.len());
        }
        Ok(true)
    }
}

pub struct ConversationSearchIndex {
    conn: Connection,
}

impl ConversationSearchIndex {
    fn init(mut conn: Connection) -> Result<Self, ProjectError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS search_doc (
               id TEXT PRIMARY KEY,
               kind TEXT NOT NULL,
               workspace_id TEXT NOT NULL,
               title TEXT NOT NULL,
               body TEXT NOT NULL,
               message_id TEXT,
               session_id TEXT,
               memory_id TEXT,
               updated_at TEXT NOT NULL
             );
             CREATE VIRTUAL TABLE IF NOT EXISTS search_fts
               USING fts5(id UNINDEXED, title, body, tokenize='trigram');",
        )
        .map_err(|e| ProjectError::new("SQLITE_ERROR", e.to_string()))?;
        // Version zero allowed independent FTS rowids. Publish the rebuilt postings and
        // generation together so concurrent readers see one consistent index.
        const PAIRED_ROWIDS: i64 = 1;
        let generation =
            |db: &Connection| db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0));
        if generation(&conn).map_err(sql_error)? != PAIRED_ROWIDS {
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(sql_error)?;
            match generation(&tx).map_err(sql_error)? {
                0 => {
                    tx.execute_batch("DELETE FROM search_fts;
                        INSERT INTO search_fts(rowid,id,title,body) SELECT rowid,id,title,body FROM search_doc;")
                        .map_err(sql_error)?;
                    tx.pragma_update(None, "user_version", PAIRED_ROWIDS)
                        .map_err(sql_error)?;
                }
                PAIRED_ROWIDS => (),
                _ => return Err(ProjectError::code("SEARCH_INDEX_VERSION_UNSUPPORTED")),
            }
            tx.commit().map_err(sql_error)?;
        }
        Ok(Self { conn })
    }

    pub fn open(file: &Path) -> Result<Self, ProjectError> {
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir).map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        }
        let conn =
            Connection::open(file).map_err(|e| ProjectError::new("SQLITE_ERROR", e.to_string()))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, ProjectError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| ProjectError::new("SQLITE_ERROR", e.to_string()))?;
        Self::init(conn)
    }

    pub fn size(&self) -> Result<usize, ProjectError> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM search_doc", [], |r| r.get(0))
            .map_err(|e| ProjectError::new("SQLITE_ERROR", e.to_string()))?;
        Ok(n as usize)
    }

    fn sqlite_bytes(&self) -> Result<usize, ProjectError> {
        let pages: usize = self
            .conn
            .pragma_query_value(None, "page_count", |row| row.get(0))
            .map_err(sql_error)?;
        let page_size: usize = self
            .conn
            .pragma_query_value(None, "page_size", |row| row.get(0))
            .map_err(sql_error)?;
        Ok(pages.saturating_mul(page_size))
    }

    pub fn upsert(&self, doc: &ConversationSearchDocument) -> Result<bool, ProjectError> {
        if !indexable(doc) {
            return Ok(false);
        }
        self.apply_delta(std::iter::empty(), [doc])?;
        Ok(true)
    }

    pub fn remove(&self, id: &str) -> Result<bool, ProjectError> {
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        self.remove_tokens(&tx, id)?;
        let n = tx
            .execute("DELETE FROM search_doc WHERE id = ?1", [id])
            .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(n > 0)
    }

    fn remove_tokens(&self, conn: &Connection, id: &str) -> Result<(), ProjectError> {
        let sql =
            "DELETE FROM search_fts WHERE rowid = (SELECT rowid FROM search_doc WHERE id = ?1)";
        conn.prepare_cached(sql)
            .map_err(sql_error)?
            .execute([id])
            .map_err(sql_error)?;
        Ok(())
    }

    pub fn apply_delta<'a>(
        &self,
        removed: impl IntoIterator<Item = &'a str>,
        upserted: impl IntoIterator<Item = &'a ConversationSearchDocument>,
    ) -> Result<(), ProjectError> {
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        {
            let mut delete = tx
                .prepare_cached("DELETE FROM search_doc WHERE id = ?1")
                .map_err(sql_error)?;
            for id in removed {
                self.remove_tokens(&tx, id)?;
                delete.execute([id]).map_err(sql_error)?;
            }
            self.write_documents(&tx, upserted.into_iter().filter(|doc| indexable(doc)), true)?;
        }
        tx.commit().map_err(sql_error)
    }

    pub fn rebuild(&self, docs: &[ConversationSearchDocument]) -> Result<(), ProjectError> {
        self.rebuild_from(docs.iter())
    }

    fn rebuild_from<'a>(
        &self,
        docs: impl DoubleEndedIterator<Item = &'a ConversationSearchDocument>,
    ) -> Result<(), ProjectError> {
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        tx.execute_batch("DELETE FROM search_doc; DELETE FROM search_fts;")
            .map_err(sql_error)?;
        let mut seen = HashSet::new();
        let unique = docs
            .rev()
            .filter(|doc| indexable(doc) && seen.insert(doc.id.trim()));
        self.write_documents(&tx, unique, false)?;
        tx.commit().map_err(sql_error)
    }

    fn write_documents<'a>(
        &self,
        conn: &Connection,
        docs: impl Iterator<Item = &'a ConversationSearchDocument>,
        replace: bool,
    ) -> Result<(), ProjectError> {
        let mut insert = conn.prepare_cached(
            "INSERT INTO search_doc(id, kind, workspace_id, title, body, message_id, session_id, memory_id, updated_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
        ).map_err(sql_error)?;
        let mut delete = conn
            .prepare_cached("DELETE FROM search_doc WHERE id = ?1")
            .map_err(sql_error)?;
        let mut insert_fts = conn
            .prepare_cached("INSERT INTO search_fts(rowid, id, title, body) VALUES(?1, ?2, ?3, ?4)")
            .map_err(sql_error)?;
        for doc in docs {
            let id = doc.id.trim();
            if replace {
                self.remove_tokens(conn, id)?;
                delete.execute([id]).map_err(sql_error)?;
            }
            insert
                .execute(params![
                    id,
                    doc.kind,
                    doc.workspace_id,
                    doc.title,
                    doc.text,
                    doc.message_id,
                    doc.session_id,
                    doc.memory_id,
                    doc.updated_at,
                ])
                .map_err(sql_error)?;
            insert_fts
                .execute(params![conn.last_insert_rowid(), id, doc.title, doc.text,])
                .map_err(sql_error)?;
        }
        Ok(())
    }

    pub fn sync(&self, docs: &[ConversationSearchDocument]) -> Result<(), ProjectError> {
        let mut by_id: BTreeMap<String, ConversationSearchDocument> = BTreeMap::new();
        for doc in docs {
            let id = doc.id.trim();
            if !id.is_empty() && valid_kind(&doc.kind) {
                let mut d = doc.clone();
                d.id = id.to_owned();
                by_id.insert(id.to_owned(), d);
            }
        }
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM search_doc")
            .map_err(|e| ProjectError::new("SQLITE_ERROR", e.to_string()))?;
        let existing_ids: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| ProjectError::new("SQLITE_ERROR", e.to_string()))?
            .filter_map(Result::ok)
            .collect();
        drop(stmt);

        for old_id in existing_ids {
            if !by_id.contains_key(&old_id) {
                let _ = self.remove(&old_id)?;
            }
        }
        for doc in by_id.values() {
            let _ = self.upsert(doc)?;
        }
        Ok(())
    }

    pub fn search(
        &self,
        query: &str,
        workspace_id: Option<&str>,
        kinds: Option<&[&str]>,
        limit: usize,
    ) -> Result<Vec<ConversationSearchHit>, ProjectError> {
        let cap = if limit == 0 { DEFAULT_LIMIT } else { limit };
        let needle = query.trim().to_lowercase();
        // Fetch just the SQLite candidates. Reading every document into Rust
        // to discard it after FTS makes a rare hit pay the full corpus cost.
        let (predicate, term) = if needle.is_empty() {
            ("?1 = ''", String::new())
        } else if needle.chars().count() < 3 {
            (
                "lower(title) LIKE ?1 ESCAPE '\\' OR lower(body) LIKE ?1 ESCAPE '\\'",
                like_pattern(&needle),
            )
        } else {
            (
                "id IN (SELECT id FROM search_fts WHERE search_fts MATCH ?1)",
                fts_phrase(&needle),
            )
        };

        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT id, kind, workspace_id, title, body, message_id, session_id, memory_id, updated_at
                 FROM search_doc WHERE {predicate}"
            ))
            .map_err(|e| ProjectError::new("SQLITE_ERROR", e.to_string()))?;
        let rows: Vec<ConversationSearchDocument> = stmt
            .query_map(params![term], |r| {
                Ok(ConversationSearchDocument {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    workspace_id: r.get(2)?,
                    title: r.get(3)?,
                    text: r.get(4)?,
                    message_id: r.get(5)?,
                    session_id: r.get(6)?,
                    memory_id: r.get(7)?,
                    updated_at: r.get(8)?,
                })
            })
            .map_err(|e| ProjectError::new("SQLITE_ERROR", e.to_string()))?
            .filter_map(Result::ok)
            .collect();

        let mut scored: Vec<(i32, ConversationSearchDocument)> = Vec::new();
        for doc in rows {
            if let Some(ws) = workspace_id
                && doc.workspace_id != ws
            {
                continue;
            }
            if let Some(allowed) = kinds
                && !allowed.contains(&doc.kind.as_str())
            {
                continue;
            }
            let sc = score_doc(&doc, &needle);
            if sc >= 0 {
                scored.push((sc, doc));
            }
        }
        scored.sort_by(|(sa, a), (sb, b)| {
            sb.cmp(sa)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(scored.into_iter().take(cap).map(|(_, d)| d).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryItem;
    use serde_json::json;

    #[test]
    fn legacy_disk_rowids_rebuild_atomically_across_concurrent_readers() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("search.sqlite");
        let previous = ConversationSearchIndex::open(&path).unwrap();
        let doc = |id: &str, kind: &str| ConversationSearchDocument {
            id: id.into(),
            kind: kind.into(),
            workspace_id: "scope".into(),
            title: "物料清单".into(),
            text: "项目物料清单".into(),
            message_id: None,
            session_id: None,
            memory_id: None,
            updated_at: "t".into(),
        };
        let a = doc("a", "message");
        let b = doc("b", "memory");
        previous.apply_delta([], [&a, &b]).unwrap();
        previous
            .conn
            .execute_batch("PRAGMA user_version=0; UPDATE search_fts SET rowid=rowid+200; BEGIN;")
            .unwrap();
        let old = previous.search("物料清单", None, None, 10).unwrap();
        let current = ConversationSearchIndex::open(&path).unwrap();
        let matching:i64=current.conn.query_row("SELECT count(*) FROM search_doc d JOIN search_fts f ON d.rowid=f.rowid AND d.id=f.id",[],|r|r.get(0)).unwrap();
        assert_eq!(matching, 2);
        assert_eq!(current.search("物料清单", None, None, 10).unwrap(), old);
        assert_eq!(
            current
                .search("物料清单", None, Some(&["memory"]), 10)
                .unwrap(),
            std::slice::from_ref(&b)
        );
        current.apply_delta(["a"], []).unwrap();
        assert_eq!(previous.search("物料清单", None, None, 10).unwrap(), old);
        previous.conn.execute_batch("COMMIT;").unwrap();
        assert_eq!(previous.search("物料清单", None, None, 10).unwrap(), [b]);
    }

    #[test]
    fn delta_rolls_back_both_tables_and_respects_cross_partition_last_wins() {
        let doc = |id: &str, text: &str| ConversationSearchDocument {
            id: id.into(),
            title: text.into(),
            text: text.into(),
            kind: "memory".into(),
            workspace_id: "ws".into(),
            message_id: None,
            session_id: None,
            memory_id: Some(id.into()),
            updated_at: String::new(),
        };
        let index = ConversationSearchIndex::open_in_memory().unwrap();
        let retained = doc("retained", "retained old token");
        let removed = doc("removed", "deletable token");
        index.rebuild(&[retained.clone(), removed.clone()]).unwrap();
        index
            .conn
            .execute_batch(
                "CREATE TRIGGER fail_update BEFORE INSERT ON search_doc WHEN new.title = 'error'
             BEGIN SELECT RAISE(ABORT, 'test rollback'); END;",
            )
            .unwrap();
        assert!(
            index
                .apply_delta(["removed"], [&doc("retained", "error")])
                .is_err()
        );
        assert_eq!(
            index.search("old token", None, None, 50).unwrap(),
            [retained]
        );
        assert_eq!(
            index.search("deletable", None, None, 50).unwrap(),
            [removed]
        );

        let earlier = doc("duplicate", "source fallback");
        let later = doc("duplicate", "winning source");
        let background = SearchPartition::new(
            (0..20)
                .map(|i| doc(&format!("background-{i}"), "ordinary"))
                .collect(),
        );
        let first = SearchPartition::new(vec![earlier.clone()]);
        let last = SearchPartition::new(vec![later.clone()]);
        let mut overlay = PartitionedSearchIndex::default();
        let prefix = || {
            vec![
                ("background".into(), Arc::clone(&background)),
                ("first".into(), Arc::clone(&first)),
            ]
        };
        let mut both = prefix();
        both.push(("last".into(), last));
        assert_eq!(overlay.search(both, "source", None, 50).unwrap(), [later]);
        assert_eq!(
            overlay.search(prefix(), "source", None, 50).unwrap(),
            [earlier]
        );
        assert_eq!(overlay.last_delta, (0, 1));
        assert_eq!(overlay.rebuilds, 1);
    }

    #[test]
    fn incremental_sync_matches_rebuild_and_handles_cjk_ranking() {
        let bots = vec![json!({
            "workspaceId": "ws-1",
            "profile": { "displayName": "构建助手" },
            "preview": "负责工作区构建与发布",
            "lastActiveAt": "2026-11-21T00:00:00.000Z",
        })];
        let msg = json!({
            "id": "m-1",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "数据库连接池配置已完成检查。",
            "createdAt": "2026-11-21T00:01:00.000Z",
        });
        let tasks = vec![json!({
            "workspaceId": "ws-1",
            "sessionId": "s-1",
            "title": "deploy-service",
            "updatedAt": "2026-11-21T00:02:00.000Z",
        })];
        let mem = MemoryItem {
            id: "mem-1".into(),
            scope: "project".into(),
            kind: "fact".into(),
            text: "数据库连接池最大连接数为 16".into(),
            trust: "verified".into(),
            source_refs: vec!["ev-1".into()],
            pinned: false,
            status: "active".into(),
            confirmed_count: 1,
            created_at: "2026-11-21T00:03:00.000Z".into(),
            updated_at: "2026-11-21T00:03:00.000Z".into(),
            last_used_at: None,
            workspace_id: Some("ws-1".into()),
            anchor_message_id: None,
            forget_reason: None,
            expires_at: None,
            topic_key: None,
            topic_value: None,
            file_anchors: None,
            needs_reverify: None,
            conflict_id: None,
            superseded_by: None,
            maintenance_reason: None,
            conflicts_with: None,
            extra: Default::default(),
        };

        let docs = collect_conversation_search_documents(&bots, &[("ws-1", &msg)], &tasks, &[mem]);
        let idx_rebuilt = ConversationSearchIndex::open_in_memory().unwrap();
        idx_rebuilt.rebuild(&docs).unwrap();

        let idx_synced = ConversationSearchIndex::open_in_memory().unwrap();
        idx_synced
            .upsert(&ConversationSearchDocument {
                id: "stale:1".into(),
                kind: "bot".into(),
                workspace_id: "ws-1".into(),
                title: "stale".into(),
                text: "stale".into(),
                message_id: None,
                session_id: None,
                memory_id: None,
                updated_at: "".into(),
            })
            .unwrap();
        idx_synced.sync(&docs).unwrap();
        assert_eq!(idx_synced.size().unwrap(), docs.len());

        let cjk_rebuilt = idx_rebuilt.search("连接池", None, None, 10).unwrap();
        let cjk_synced = idx_synced.search("连接池", None, None, 10).unwrap();
        assert_eq!(cjk_rebuilt, cjk_synced);
        assert_eq!(cjk_rebuilt.len(), 2);

        let short = idx_synced
            .search("连接", Some("ws-1"), Some(&["message"]), 10)
            .unwrap();
        assert_eq!(short.len(), 1);
        assert_eq!(short[0].message_id.as_deref(), Some("m-1"));
        assert_eq!(
            idx_synced.search(" ", None, None, 10).unwrap().len(),
            docs.len()
        );
        assert!(
            idx_synced
                .search("missing needle", None, None, 10)
                .unwrap()
                .is_empty()
        );

        // Exact title match ranks first (score 300)
        let exact = idx_synced.search("deploy-service", None, None, 10).unwrap();
        assert_eq!(exact[0].kind, "task");
        assert_eq!(exact[0].session_id.as_deref(), Some("s-1"));
    }
}
