//! Read-only archive. The trusted catalog binds opaque blob names to registered scopes.
use super::*;
use serde::Deserialize;
use std::{
    fs,
    io::{BufRead, BufReader},
};
#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ArchiveScope {
    pub workspace_id: String,
    pub bot_id: String,
}
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub enum ArchiveRecordKind {
    Root,
    H,
    Sibling,
    MatterThread,
    Worker,
    GroupChat,
    Detached,
    Wake,
    Notice,
    Journal,
    GoalPlan,
    Profile,
    Queue,
    Cursor,
    Inbox,
    AliasEvidence,
    ExecutionEvidence,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveEntry {
    pub scope: ArchiveScope,
    pub kind: ArchiveRecordKind,
    pub legacy_key: String,
    pub citation: String,
    pub summary: String,
    pub digest: String,
    pub bytes: u64,
    pub line_boundary: u64,
    pub chunks: Vec<String>,
    pub generation: i64,
    pub authorized: bool,
}
#[derive(Debug)]
pub enum ArchiveError {
    Unauthorized,
    HistoricalSourceUnavailable { citation: String, summary: String },
    Invalid,
}
pub struct LegacyArchiveReader {
    root: PathBuf,
    entries: Vec<ArchiveEntry>,
}
#[derive(Debug)]
pub struct LegacyThreadPage {
    pub messages: Vec<Value>,
    pub next_cursor: Option<u64>,
}
type ArchiveResult<T> = std::result::Result<T, ArchiveError>;
pub fn open_read_only(root: &Path) -> ArchiveResult<LegacyArchiveReader> {
    let entries = serde_json::from_slice(
        &fs::read(root.join("catalog.json")).map_err(|_| ArchiveError::Invalid)?,
    )
    .map_err(|_| ArchiveError::Invalid)?;
    Ok(LegacyArchiveReader {
        root: root.to_owned(),
        entries,
    })
}
impl LegacyArchiveReader {
    pub fn open_read_only(root: &Path) -> ArchiveResult<Self> {
        open_read_only(root)
    }
    pub fn locate_archived_artifact(
        &self,
        scope: &ArchiveScope,
        kind: ArchiveRecordKind,
        key: &str,
    ) -> ArchiveResult<&ArchiveEntry> {
        let mut matches = self
            .entries
            .iter()
            .filter(|e| e.authorized && e.scope == *scope && e.kind == kind && e.legacy_key == key);
        let entry = matches.next().ok_or(ArchiveError::Unauthorized)?;
        if matches.next().is_some() {
            return Err(ArchiveError::Unauthorized);
        }
        Ok(entry)
    }
    pub fn read_legacy_matter_thread(
        &self,
        scope: &ArchiveScope,
        matter: &str,
        message: Option<&str>,
        cursor: Option<u64>,
        limit: usize,
    ) -> ArchiveResult<LegacyThreadPage> {
        let e = self.locate_archived_artifact(scope, ArchiveRecordKind::MatterThread, matter)?;
        let missing = || ArchiveError::HistoricalSourceUnavailable {
            citation: e.citation.clone(),
            summary: e.summary.clone(),
        };
        if e.digest.len() != 64 || !e.digest.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(missing());
        }
        let path = self.root.join(&e.digest);
        if fs::symlink_metadata(&path)
            .map_err(|_| missing())?
            .file_type()
            .is_symlink()
        {
            return Err(missing());
        }
        if super::importer::file_digest(&path).map_err(|_| missing())? != e.digest {
            return Err(missing());
        }
        let file = fs::File::open(path).map_err(|_| missing())?;
        let mut messages = Vec::new();
        let mut found = message.is_none();
        for (i, line) in BufReader::new(file).lines().enumerate() {
            if (i as u64) < cursor.unwrap_or_default() {
                continue;
            }
            let row: Value =
                serde_json::from_str(&line.map_err(|_| missing())?).map_err(|_| missing())?;
            found |= row["id"].as_str() == message;
            if !found {
                continue;
            }
            if messages.len() >= limit.clamp(1, 512) {
                return Ok(LegacyThreadPage {
                    messages,
                    next_cursor: Some(i as u64),
                });
            }
            messages.push(row)
        }
        if !found {
            return Err(missing());
        }
        Ok(LegacyThreadPage {
            messages,
            next_cursor: None,
        })
    }
}
