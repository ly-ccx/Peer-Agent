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
    SegmentManifest,
    StreamMarker,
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
fn check_access(root: &Path) -> ArchiveResult<()> {
    if root
        .parent()
        .is_none_or(crate::matter::erasure::archive_blocked)
    {
        return Err(ArchiveError::Unauthorized);
    }
    Ok(())
}
pub fn open_read_only(root: &Path) -> ArchiveResult<LegacyArchiveReader> {
    check_access(root)?;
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
        Ok(self.parts(scope, kind, key)?[0])
    }

    fn parts(
        &self,
        scope: &ArchiveScope,
        kind: ArchiveRecordKind,
        key: &str,
    ) -> ArchiveResult<Vec<&ArchiveEntry>> {
        check_access(&self.root)?;
        let mut parts: Vec<_> = self
            .entries
            .iter()
            .filter(|e| e.scope == *scope && e.kind == kind && e.legacy_key == key)
            .collect();
        if parts.is_empty()
            || parts.iter().any(|e| !e.authorized)
            || (parts.len() > 1 && kind != ArchiveRecordKind::MatterThread)
        {
            return Err(ArchiveError::Unauthorized);
        }
        parts.sort_by_key(|e| e.generation);
        if kind == ArchiveRecordKind::MatterThread
            && parts
                .iter()
                .enumerate()
                .any(|(index, e)| e.generation != index as i64 + 1)
        {
            return Err(ArchiveError::HistoricalSourceUnavailable {
                citation: parts[0].citation.clone(),
                summary: parts[0].summary.clone(),
            });
        }
        Ok(parts)
    }
    pub fn read_legacy_matter_thread(
        &self,
        scope: &ArchiveScope,
        matter: &str,
        message: Option<&str>,
        cursor: Option<u64>,
        limit: usize,
    ) -> ArchiveResult<LegacyThreadPage> {
        let parts = self.parts(scope, ArchiveRecordKind::MatterThread, matter)?;
        let mut messages = Vec::new();
        let mut found = message.is_none();
        let mut index = 0u64;
        let mut next_cursor = None;
        for e in &parts {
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
            if next_cursor.is_some() {
                continue;
            }
            let file = fs::File::open(path).map_err(|_| missing())?;
            for line in BufReader::new(file).lines() {
                let i = index;
                index += 1;
                let line = line.map_err(|_| missing())?;
                if i < cursor.unwrap_or_default() {
                    continue;
                }
                let row: Value = serde_json::from_str(&line).map_err(|_| missing())?;
                found |= row["id"].as_str() == message;
                if !found {
                    continue;
                }
                if messages.len() >= limit.clamp(1, 512) {
                    next_cursor = Some(i);
                    break;
                }
                messages.push(row);
            }
        }
        let missing = || ArchiveError::HistoricalSourceUnavailable {
            citation: parts[0].citation.clone(),
            summary: parts[0].summary.clone(),
        };
        if !found {
            return Err(missing());
        }
        check_access(&self.root)?;
        Ok(LegacyThreadPage {
            messages,
            next_cursor,
        })
    }
}

impl MatterKernelV10 {
    /// Only a mapped member of this registration's verified direct chain
    /// may stand as the original principal of an existing obligation.
    pub fn proves_legacy_principal(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        original: &str,
    ) -> Result<bool> {
        Ok(self.db.prepare("SELECT 1 FROM logical_conversations c
        JOIN legacy_map r ON r.workspace_id=c.workspace_id AND r.kind='conversation' AND r.old_key=c.bot_id AND r.new_id=c.logical_conversation_id AND r.disposition='mapped'
        JOIN legacy_map s ON s.workspace_id=c.workspace_id AND s.kind='source' AND s.new_id=c.logical_conversation_id AND s.disposition='mapped'
        WHERE c.workspace_id=? AND c.bot_id=? AND c.logical_conversation_id=?
        AND s.proof_json->>'$[0].scope.bot_id'=c.bot_id AND s.proof_json->>'$[0].scope.workspace_id'=c.workspace_id
        AND s.proof_json->>'$[0].conversation'=? AND s.proof_json->>'$[0].kind' IN ('Root','H')
        AND s.proof_json->>'$[1].digest'=s.source_digest")?.exists(params![w,bot,l,original])?)
    }
}
