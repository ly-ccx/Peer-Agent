//! Project & user memory store (`projects/<workspaceId>/memory/items.jsonl`
//! and `memory/items.jsonl`) with secret redaction, conflict detection,
//! rebuildable SQLite FTS5 trigram search, and frozen work-session snapshots.
//!
//! Matches `packages/runtime-node/src/memory/*` (ADR 81).
//! JSONL is the canonical source of truth; the SQLite index is a disposable cache.

pub mod admission;
mod belief;
pub mod conflict;
pub mod consolidate;
pub mod curator;
pub mod episodes;
#[cfg(test)]
mod eval_harness;
pub mod file_anchors;
pub(crate) mod hot;
mod hybrid;
pub mod index;
pub mod maintenance;
pub mod managed;
pub mod migration;
#[cfg(test)]
mod phase_one_tests;
pub mod policy;
pub(crate) mod proposal;
pub mod purge;
mod queue;
pub mod review;
pub(crate) mod search;
pub(crate) use search::MemorySearch;
pub mod snapshot;

use crate::{ProjectError, is_valid_workspace_id, now_iso, parse_iso_ms};
use peer_protocol::memory::MemoryScopeKey;
use peer_store::{DirectoryLock, SourceRevision, memory_governance::MemoryGovernance};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::sync::{Mutex, OnceLock};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

pub use admission::{
    AdmissionContext, AdmissionDecision, CuratorCandidate, decide_memory_admission,
    parse_curator_output, validate_curator_candidate,
};
pub use conflict::{MemoryConflictDecision, memory_conflict_decision};
pub use curator::{
    CURATOR_EXCLUDED_CAPABILITY_PREFIXES, CuratorOutcome, MemoryCurator, curator_prompt,
};
pub use episodes::{
    CURATOR_INTERVAL_MS, CuratorClock, EpisodeLog, MemoryCandidateRecord, MemoryEpisode,
    USER_INPUTS_PER_RUN, fingerprint_material, is_task_end_event,
};
pub use file_anchors::{capture_file_anchors, read_file_anchor};
pub use index::{MemoryHit, MemoryIndex};
pub use maintenance::{MaintenanceOutcome, MemoryMaintenance};
pub(crate) mod worker;
pub use snapshot::{FrozenMemoryItem, MemorySnapshot, create_snapshot, read_snapshots};

pub(crate) fn has_maintenance_sources(home: &Path, ws: &str) -> bool {
    [
        home.join("memory"),
        home.join("projects").join(ws).join("memory"),
        home.join("project-runtime/memory-governance.sqlite"),
    ]
    .iter()
    .any(|path| path.try_exists().unwrap_or(true))
}

const TEXT_MAX: usize = 2000;
const REASON_MAX: usize = 500;
const REF_MAX: usize = 200;
const REF_COUNT_MAX: usize = 16;
const INFERRED_STALE_MS: i64 = 90 * 24 * 60 * 60 * 1000;
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
struct SearchTombstone {
    id: String,
    status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryFileAnchor {
    pub path: String,
    pub content_hash: String,
    #[serde(default)]
    pub commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryItem {
    pub id: String,
    pub scope: String,
    pub kind: String,
    pub text: String,
    pub trust: String,
    pub source_refs: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    pub status: String,
    #[serde(default = "default_confirmed_count")]
    pub confirmed_count: u32,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forget_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_anchors: Option<Vec<MemoryFileAnchor>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_reverify: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maintenance_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflicts_with: Option<Vec<String>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn default_confirmed_count() -> u32 {
    1
}

pub use peer_store::memory_markdown::legacy_memory_secret_reason as memory_secret_reason;

/// Matches `isEffectiveMemory` in `packages/runtime-node/src/memory/memory-store.mjs`.
pub fn is_effective_memory(item: &MemoryItem, at_ms: i64) -> bool {
    if item.status != "active" || item.needs_reverify == Some(true) {
        return false;
    }
    if item
        .expires_at
        .as_deref()
        .is_some_and(|exp| expiry_ms(exp).is_none_or(|ms| ms <= at_ms))
    {
        return false;
    }
    if item.pinned || item.kind == "responsibility" {
        return true;
    }
    if item.kind == "preference" && item.trust == "inferred" {
        let reference = item
            .last_used_at
            .as_deref()
            .unwrap_or(item.created_at.as_str());
        if let Some(ref_ms) = parse_iso_ms(reference)
            && at_ms.saturating_sub(ref_ms) >= INFERRED_STALE_MS
        {
            return false;
        }
    }
    true
}

fn expiry_ms(exp: &str) -> Option<i64> {
    parse_iso_ms(exp).or_else(|| {
        Some(
            time::Date::parse(exp, &time::format_description::well_known::Iso8601::DATE)
                .ok()?
                .midnight()
                .assume_utc()
                .unix_timestamp()
                * 1000,
        )
    })
}

fn valid_kind(kind: &str) -> bool {
    matches!(
        kind,
        "fact"
            | "preference"
            | "decision"
            | "procedure"
            | "responsibility"
            | "project_preference"
            | "user_preference"
            | "user_profile"
            | "cross_project_rule"
    )
}

fn valid_status(status: &str) -> bool {
    matches!(status, "active" | "forgotten" | "expired" | "conflicted")
}

fn valid_topic_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 120 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn normalize_item(mut item: MemoryItem) -> Option<MemoryItem> {
    item.id = item.id.trim().to_owned();
    item.text = item.text.trim().to_owned();
    if item.id.is_empty()
        || item.id.len() > 200
        || item.text.is_empty()
        || item.text.chars().count() > TEXT_MAX
        || !valid_kind(&item.kind)
        || !valid_status(&item.status)
    {
        return None;
    }
    let inferred_pref = item.trust == "inferred"
        && item.kind == "preference"
        && item.scope == "user"
        && item.confirmed_count >= 3;
    if item.trust != "stated" && item.trust != "verified" && !inferred_pref {
        return None;
    }
    match item.scope.as_str() {
        "project" => {
            if matches!(
                item.kind.as_str(),
                "preference" | "user_preference" | "user_profile" | "cross_project_rule"
            ) {
                return None;
            }
            if !item
                .workspace_id
                .as_deref()
                .is_some_and(is_valid_workspace_id)
            {
                return None;
            }
        }
        "user" => {
            if !matches!(
                item.kind.as_str(),
                "preference" | "user_preference" | "user_profile" | "cross_project_rule"
            ) {
                return None;
            }
            item.workspace_id = None;
        }
        _ => return None,
    }
    if item.source_refs.is_empty() || item.source_refs.len() > REF_COUNT_MAX {
        return None;
    }
    for r in &mut item.source_refs {
        *r = r.trim().to_owned();
        if r.is_empty() || r.len() > REF_MAX {
            return None;
        }
    }
    if let Some(ref tk) = item.topic_key {
        if !valid_topic_key(tk) {
            return None;
        }
        let tv = item.topic_value.as_ref()?;
        let tv_trim = tv.trim();
        if tv_trim.is_empty() || tv_trim.len() > 200 || memory_secret_reason(tv_trim).is_some() {
            return None;
        }
        item.topic_key = Some(tk.to_lowercase());
        item.topic_value = Some(tv_trim.to_lowercase());
    }
    if let Some(ref anchors) = item.file_anchors {
        if anchors.len() > 16 {
            return None;
        }
        for anchor in anchors {
            if anchor.path.is_empty()
                || anchor.path.len() > 500
                || anchor.path.starts_with('/')
                || anchor.path.contains('\\')
                || anchor.path.split('/').any(|seg| seg == "..")
                || anchor.content_hash.is_empty()
                || anchor.content_hash.len() > 128
            {
                return None;
            }
        }
    }
    Some(item)
}

pub struct WriteMemoryRequest<'a> {
    pub scope: &'a str,
    pub workspace_id: Option<&'a str>,
    pub kind: &'a str,
    pub text: &'a str,
    pub trust: &'a str,
    pub source_refs: Vec<String>,
    pub pinned: bool,
    pub anchor_message_id: Option<&'a str>,
    pub expires_at: Option<&'a str>,
    pub topic_key: Option<&'a str>,
    pub topic_value: Option<&'a str>,
    pub file_anchors: Option<Vec<MemoryFileAnchor>>,
}

pub struct WriteCuratedMemoryRequest<'a> {
    pub scope: &'a str,
    pub workspace_id: Option<&'a str>,
    pub kind: &'a str,
    pub text: &'a str,
    pub trust: &'a str,
    pub source_refs: Vec<String>,
    pub confirmed_count: u32,
    pub pinned: bool,
    pub anchor_message_id: Option<&'a str>,
    pub expires_at: Option<&'a str>,
    pub topic_key: Option<&'a str>,
    pub topic_value: Option<&'a str>,
    pub file_anchors: Option<Vec<MemoryFileAnchor>>,
}

#[derive(Debug, Clone, Default)]
pub struct MemoryFilter<'a> {
    pub scope: Option<&'a str>,
    pub workspace_id: Option<&'a str>,
    pub kind: Option<&'a str>,
    pub status: Option<&'a str>,
}

pub(crate) fn is_global_bot(home: &Path, workspace: &str) -> bool {
    crate::BotProfileStore::new(home)
        .read(workspace)
        .is_some_and(|profile| profile.is_global())
}

pub fn bot_memory_scope(
    home: &Path,
    workspace: &str,
) -> Result<peer_protocol::memory::MemoryScopeKey, ProjectError> {
    use peer_protocol::memory::MemoryScopeKey;
    if is_global_bot(home, workspace) {
        Ok(MemoryScopeKey::global())
    } else {
        MemoryScopeKey::project(workspace).map_err(|_| ProjectError::code("INVALID_WORKSPACE"))
    }
}

pub struct MemoryStore {
    data_home: PathBuf,
}

#[derive(PartialEq)]
struct CorpusGeneration {
    home: PathBuf,
    workspace: String,
    policy: (u64, String, String),
    epochs: Vec<Option<u64>>,
    sources: Vec<Option<SourceRevision>>,
}

type CachedCorpus = Option<(CorpusGeneration, AdmittedIndex)>;
static ADMITTED_FTS: OnceLock<Mutex<CachedCorpus>> = OnceLock::new();

struct AdmittedIndex {
    index: hybrid::HybridIndex,
    rows: BTreeMap<String, MemoryItem>,
    evaluated: i64,
    expires: Option<i64>,
}

impl AdmittedIndex {
    fn build(items: Vec<MemoryItem>, now: i64) -> Result<Self, ProjectError> {
        let items: Vec<_> = items
            .into_iter()
            .filter(|row| is_effective_memory(row, now))
            .collect();
        let expires = items.iter().filter_map(search::next_expiry).min();
        let index = hybrid::HybridIndex::in_memory()?;
        index.rebuild(&items)?;
        Ok(Self {
            index,
            rows: items.into_iter().map(|row| (row.id.clone(), row)).collect(),
            evaluated: now,
            expires,
        })
    }

    fn valid_at(&self, now: i64) -> bool {
        now >= self.evaluated && self.expires.is_none_or(|at| now < at)
    }

    fn query(&self, query: &str, cwd: &str, limit: usize) -> Result<Vec<MemoryItem>, ProjectError> {
        Ok(self
            .index
            .search(query, cwd, limit)?
            .into_iter()
            .filter_map(|hit| self.rows.get(&hit).cloned())
            .collect())
    }
}

impl MemoryStore {
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        Self {
            data_home: data_home.as_ref().to_path_buf(),
        }
    }

    pub fn user_file(&self) -> PathBuf {
        self.data_home.join("memory").join("items.jsonl")
    }

    pub fn project_file(&self, workspace_id: &str) -> Result<PathBuf, ProjectError> {
        if !is_valid_workspace_id(workspace_id) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        if is_global_bot(&self.data_home, workspace_id) {
            return Err(ProjectError::code("GLOBAL_MEMORY_SCOPE_REQUIRED"));
        }
        Ok(self
            .data_home
            .join("projects")
            .join(workspace_id)
            .join("memory")
            .join("items.jsonl"))
    }

    pub fn index_file(&self, workspace_id: Option<&str>) -> Result<PathBuf, ProjectError> {
        if let Some(ws) = workspace_id
            && !is_valid_workspace_id(ws)
        {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        Ok(self
            .data_home
            .join("cache")
            .join("memory-index")
            .join("memory-index.sqlite"))
    }

    fn fold_file(&self, file: &Path) -> Vec<MemoryItem> {
        self.read_folded(file, false).unwrap_or_default()
    }

    fn read_folded(&self, file: &Path, search_tombstones: bool) -> Option<Vec<MemoryItem>> {
        if !migration::legacy_read_allowed(&self.data_home) {
            return None;
        }
        let raw = fs::read_to_string(file).ok()?;
        let mut folded: BTreeMap<String, MemoryItem> = BTreeMap::new();
        for line in raw.lines().filter(|line| !line.trim().is_empty()) {
            let parsed = serde_json::from_str::<MemoryItem>(line);
            if search_tombstones {
                // These states may be lightweight tombstones without a body.
                let tombstone = match &parsed {
                    Ok(row) if matches!(row.status.as_str(), "inactive" | "deleted") => {
                        Some(row.id.clone())
                    }
                    Err(_) => serde_json::from_str::<SearchTombstone>(line)
                        .ok()
                        .filter(|row| matches!(row.status.as_str(), "inactive" | "deleted"))
                        .map(|row| row.id),
                    _ => None,
                };
                if let Some(id) = tombstone {
                    folded.remove(id.trim());
                    continue;
                }
            }
            if let Some(norm) = parsed.ok().and_then(normalize_item) {
                folded.insert(norm.id.clone(), norm);
            }
        }
        let scope = if file == self.user_file() {
            MemoryScopeKey::global()
        } else {
            MemoryScopeKey::project(file.parent()?.parent()?.file_name()?.to_str()?).ok()?
        };
        match MemoryGovernance::existing_revocation_epoch(&self.data_home, &scope).ok()? {
            Some(epoch) if epoch > 0 => {
                let key = migration::read_purge_key(&self.data_home).ok()?;
                let denied = MemoryGovernance::purged_ids(
                    &self.data_home,
                    &scope,
                    &key,
                    folded.keys().map(String::as_str),
                )
                .ok()?;
                folded.retain(|id, _| !denied.contains(id));
            }
            None if self
                .data_home
                .join("project-runtime/memory-purge.key")
                .exists() =>
            {
                return None;
            }
            _ => {}
        }
        Some(folded.into_values().collect())
    }

    fn append_item(&self, file: &Path, item: &MemoryItem) -> Result<(), ProjectError> {
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir).map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        }
        let _lock = DirectoryLock::acquire(file, LOCK_TIMEOUT, None)?;
        let reference = crate::matter::memory::legacy_ref(item)
            .ok_or_else(|| ProjectError::code("invalid_memory"))?;
        if MemoryGovernance::existing_revocation_epoch(&self.data_home, &reference.scope_key)
            .map_err(|e| ProjectError::code(e.as_str()))?
            .unwrap_or_default()
            > 0
        {
            let db = proposal::existing_governance(&self.data_home)?;
            if db
                .is_purged(&reference.scope_key, &item.id)
                .map_err(|e| ProjectError::code(e.as_str()))?
            {
                return Err(ProjectError::code("purged"));
            }
            for source in &item.source_refs {
                if !db
                    .admits_source_event(&reference.scope_key, source)
                    .map_err(|e| ProjectError::code(e.as_str()))?
                {
                    return Err(ProjectError::code("purged"));
                }
            }
        }

        let mut line = serde_json::to_string(item)
            .map_err(|e| ProjectError::new("SERIALIZE_ERROR", e.to_string()))?;
        line.push('\n');
        let mut handle = OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
            .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        handle
            .write_all(line.as_bytes())
            .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        handle
            .sync_all()
            .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        Ok(())
    }

    /// Write a stated or verified memory item. Rejects secrets and `inferred` via tool path.
    pub fn write(&self, req: &WriteMemoryRequest<'_>) -> Result<MemoryItem, ProjectError> {
        self.write_details(req, Map::new())
    }
    fn write_details(
        &self,
        req: &WriteMemoryRequest<'_>,
        details: Map<String, Value>,
    ) -> Result<MemoryItem, ProjectError> {
        let _writer = migration::legacy_write_guard(&self.data_home)?;
        if req.trust == "inferred" {
            return Err(ProjectError::code("INFERRED_NOT_ALLOWED"));
        }
        if memory_secret_reason(req.text).is_some() {
            return Err(ProjectError::code("sensitive"));
        }
        let at = now_iso();
        let global = req
            .workspace_id
            .is_some_and(|id| is_global_bot(&self.data_home, id));
        let candidate = MemoryItem {
            id: peer_protocol::memory::new_memory_id(),
            scope: if global { "user" } else { req.scope }.to_owned(),
            kind: req.kind.to_owned(),
            text: req.text.to_owned(),
            trust: req.trust.to_owned(),
            source_refs: req.source_refs.clone(),
            pinned: req.pinned,
            status: "active".to_owned(),
            confirmed_count: 1,
            created_at: at.clone(),
            updated_at: at,
            last_used_at: None,
            workspace_id: req.workspace_id.filter(|_| !global).map(str::to_owned),
            anchor_message_id: req.anchor_message_id.map(str::to_owned),
            forget_reason: None,
            expires_at: req.expires_at.map(str::to_owned),
            topic_key: req.topic_key.map(str::to_owned),
            topic_value: req.topic_value.map(str::to_owned),
            file_anchors: req.file_anchors.clone(),
            needs_reverify: None,
            conflict_id: None,
            superseded_by: None,
            maintenance_reason: None,
            conflicts_with: None,
            extra: details,
        };
        let mut item =
            normalize_item(candidate).ok_or_else(|| ProjectError::code("INVALID_MEMORY"))?;
        let file = match item.scope.as_str() {
            "user" => self.user_file(),
            "project" => self.project_file(item.workspace_id.as_deref().unwrap_or(""))?,
            _ => return Err(ProjectError::code("INVALID_MEMORY")),
        };
        let existing = self.fold_file(&file);
        if let Some(same) = existing.iter().find(|old| {
            old.status == "active"
                && old.scope == item.scope
                && old.kind == item.kind
                && old.extra.get("applicability") == item.extra.get("applicability")
                && old.topic_key == item.topic_key
                && old.topic_value == item.topic_value
                && old.text.trim().eq_ignore_ascii_case(item.text.trim())
                && old.expires_at == item.expires_at
                && old.file_anchors == item.file_anchors
        }) {
            let mut confirmed = same.clone();
            if item
                .source_refs
                .iter()
                .all(|reference| confirmed.source_refs.contains(reference))
            {
                return Ok(confirmed);
            }
            confirmed.confirmed_count = confirmed.confirmed_count.saturating_add(1);
            for reference in item.source_refs {
                if !confirmed.source_refs.contains(&reference)
                    && confirmed.source_refs.len() < REF_COUNT_MAX
                {
                    confirmed.source_refs.push(reference);
                }
            }
            self.append_item(&file, &confirmed)?;
            return Ok(confirmed);
        }
        item.extra.insert(
            "revision".into(),
            serde_json::json!(peer_protocol::memory::MemoryRevision::from_bytes(
                item.text.as_bytes()
            )),
        );
        let created_at = item.created_at.clone();
        self.apply_conflict_decision(&file, &existing, &mut item, &created_at)?;
        self.append_item(&file, &item)?;
        if item.status == "active"
            && let Ok(idx_path) = self.index_file(item.workspace_id.as_deref())
            && let Ok(idx) = MemoryIndex::open(&idx_path)
        {
            let _ = idx.upsert(&item);
        }
        Ok(item)
    }

    fn retire_version(&self, item: &MemoryItem, reason: &str) -> Result<(), ProjectError> {
        let reference = crate::matter::memory::legacy_ref(item)
            .ok_or_else(|| ProjectError::code("invalid_id"))?;
        let db = migration::open_memory_governance(&self.data_home)?;
        let op = crate::sha256_json(&serde_json::json!([reason, reference]));
        db.retire_legacy_revision(
            &reference,
            &op,
            parse_iso_ms(&now_iso()).unwrap_or_default(),
        )
        .map_err(|e| ProjectError::code(e.as_str()))?;
        Ok(())
    }

    fn apply_conflict_decision(
        &self,
        file: &Path,
        existing: &[MemoryItem],
        item: &mut MemoryItem,
        at: &str,
    ) -> Result<(), ProjectError> {
        let dec = memory_conflict_decision(item, existing);
        if !dec.replace_ids.is_empty() {
            item.extra
                .insert("supersedes".into(), serde_json::json!(dec.replace_ids));
            let replace_set: std::collections::HashSet<&str> =
                dec.replace_ids.iter().map(String::as_str).collect();
            for old in existing {
                if !replace_set.contains(old.id.as_str()) {
                    continue;
                }
                self.retire_version(old, "superseded")?;
                let mut superseded = old.clone();
                superseded.status = "forgotten".to_owned();
                superseded.superseded_by = Some(item.id.clone());
                superseded.forget_reason = Some("superseded".to_owned());
                superseded.updated_at = at.to_owned();
                self.append_item(file, &superseded)?;
                if let Ok(idx_path) = self.index_file(superseded.workspace_id.as_deref())
                    && let Ok(idx) = MemoryIndex::open(&idx_path)
                {
                    let _ = idx.remove(&superseded.id);
                }
            }
        }
        if !dec.conflict_ids.is_empty() {
            let conflict_set: std::collections::HashSet<&str> =
                dec.conflict_ids.iter().map(String::as_str).collect();
            let conflict_id = format!("conf-{}", uuid::Uuid::new_v4());
            for old in existing {
                if !conflict_set.contains(old.id.as_str()) {
                    continue;
                }
                self.retire_version(old, "conflict")?;
                let mut flagged = old.clone();
                let mut list = flagged.conflicts_with.clone().unwrap_or_default();
                if !list.contains(&item.id) {
                    list.push(item.id.clone());
                }
                flagged.conflicts_with = Some(list);
                flagged.conflict_id = Some(conflict_id.clone());
                flagged.status = "conflicted".to_owned();
                flagged.updated_at = at.to_owned();
                self.append_item(file, &flagged)?;
                if let Ok(idx_path) = self.index_file(flagged.workspace_id.as_deref())
                    && let Ok(idx) = MemoryIndex::open(&idx_path)
                {
                    let _ = idx.remove(&flagged.id);
                }
            }
            item.conflict_id = Some(conflict_id);
            item.conflicts_with = Some(dec.conflict_ids);
            item.status = "conflicted".to_owned();
        }
        Ok(())
    }

    pub fn get(&self, workspace_id: Option<&str>, id: &str) -> Option<MemoryItem> {
        self.list(&MemoryFilter {
            scope: None,
            workspace_id,
            kind: None,
            status: None,
        })
        .into_iter()
        .find(|item| item.id == id)
    }

    /// Write a curated memory item (`verified` or confirmed `inferred` user preference >= 3 episodes),
    /// annotating single-value `topic_key` conflicts across active items in the same scope.
    pub fn write_curated(
        &self,
        req: &WriteCuratedMemoryRequest<'_>,
    ) -> Result<MemoryItem, ProjectError> {
        self.write_curated_with_details(req, None)
    }
    fn write_curated_with_details(
        &self,
        req: &WriteCuratedMemoryRequest<'_>,
        condition: Option<Value>,
    ) -> Result<MemoryItem, ProjectError> {
        let _writer = migration::legacy_write_guard(&self.data_home)?;
        if memory_secret_reason(req.text).is_some() {
            return Err(ProjectError::code("sensitive"));
        }
        let at = now_iso();
        let global = req
            .workspace_id
            .is_some_and(|id| is_global_bot(&self.data_home, id));
        let candidate = MemoryItem {
            id: peer_protocol::memory::new_memory_id(),
            scope: if global { "user" } else { req.scope }.to_owned(),
            kind: req.kind.to_owned(),
            text: req.text.to_owned(),
            trust: req.trust.to_owned(),
            source_refs: req.source_refs.clone(),
            pinned: req.pinned,
            status: "active".to_owned(),
            confirmed_count: req.confirmed_count.max(1),
            created_at: at.clone(),
            updated_at: at.clone(),
            last_used_at: None,
            workspace_id: req.workspace_id.filter(|_| !global).map(str::to_owned),
            anchor_message_id: req.anchor_message_id.map(str::to_owned),
            forget_reason: None,
            expires_at: req.expires_at.map(str::to_owned),
            topic_key: req.topic_key.map(str::to_owned),
            topic_value: req.topic_value.map(str::to_owned),
            file_anchors: req.file_anchors.clone(),
            needs_reverify: None,
            conflict_id: None,
            superseded_by: None,
            maintenance_reason: None,
            conflicts_with: None,
            extra: Map::new(),
        };
        let mut item =
            normalize_item(candidate).ok_or_else(|| ProjectError::code("INVALID_MEMORY"))?;
        let file = match item.scope.as_str() {
            "user" => self.user_file(),
            "project" => self.project_file(item.workspace_id.as_deref().unwrap_or(""))?,
            _ => return Err(ProjectError::code("INVALID_MEMORY")),
        };

        if let Some(condition) = condition {
            item.extra.insert("applicability".into(), condition);
        }
        let existing = self.fold_file(&file);
        self.apply_conflict_decision(&file, &existing, &mut item, &at)?;

        self.append_item(&file, &item)?;
        if item.status == "active"
            && let Ok(idx_path) = self.index_file(item.workspace_id.as_deref())
            && let Ok(idx) = MemoryIndex::open(&idx_path)
        {
            let _ = idx.upsert(&item);
        }
        Ok(item)
    }

    /// Apply deterministic maintenance transition (`status` and/or `needs_reverify`) to an item.
    pub fn mark_maintained(
        &self,
        workspace_id: &str,
        id: &str,
        status: Option<&str>,
        needs_reverify: Option<bool>,
        maintenance_reason: &str,
    ) -> Result<MemoryItem, ProjectError> {
        let _writer = migration::legacy_write_guard(&self.data_home)?;
        let (file, mut current) = self.find_visible(workspace_id, id)?;

        if let Some(st) = status {
            if !valid_status(st) {
                return Err(ProjectError::code("INVALID_MEMORY"));
            }
            current.status = st.to_owned();
        }
        if let Some(nr) = needs_reverify {
            current.needs_reverify = Some(nr);
        }
        let reason_trim = maintenance_reason.trim();
        if !reason_trim.is_empty() {
            current.maintenance_reason = Some(reason_trim.chars().take(REASON_MAX).collect());
        }
        current.updated_at = now_iso();
        self.append_item(&file, &current)?;
        if let Ok(idx_path) = self.index_file(Some(workspace_id))
            && let Ok(idx) = MemoryIndex::open(&idx_path)
        {
            if current.status == "active" && current.needs_reverify != Some(true) {
                let _ = idx.upsert(&current);
            } else {
                let _ = idx.remove(&current.id);
            }
        }
        Ok(current)
    }

    /// Tombstone an existing memory item by appending a `status = "forgotten"` record.
    pub fn forget(
        &self,
        scope: &str,
        workspace_id: Option<&str>,
        id: &str,
        reason: Option<&str>,
    ) -> Result<MemoryItem, ProjectError> {
        let _writer = migration::legacy_write_guard(&self.data_home)?;
        let file = match scope {
            "user" => self.user_file(),
            "project" if workspace_id.is_some_and(|id| is_global_bot(&self.data_home, id)) => {
                self.user_file()
            }
            "project" => self.project_file(workspace_id.unwrap_or(""))?,
            _ => return Err(ProjectError::code("INVALID_SCOPE")),
        };
        let mut current = self
            .fold_file(&file)
            .into_iter()
            .find(|item| item.id == id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        current.status = "forgotten".to_owned();
        current.updated_at = now_iso();
        if let Some(r) = reason {
            let trimmed: String = r.trim().chars().take(REASON_MAX).collect();
            if !trimmed.is_empty() {
                current.forget_reason = Some(trimmed);
            }
        }
        self.append_item(&file, &current)?;
        if let Ok(idx_path) = self.index_file(workspace_id)
            && let Ok(idx) = MemoryIndex::open(&idx_path)
        {
            let _ = idx.remove(&current.id);
        }
        Ok(current)
    }

    pub fn list(&self, filter: &MemoryFilter<'_>) -> Vec<MemoryItem> {
        let mut items = Vec::new();
        let global = filter
            .workspace_id
            .is_some_and(|id| is_global_bot(&self.data_home, id));
        let include_user = global || filter.scope.is_none() || filter.scope == Some("user");
        let include_project =
            !global && (filter.scope.is_none() || filter.scope == Some("project"));
        if include_user {
            items.extend(self.fold_file(&self.user_file()));
        }
        if include_project {
            if let Some(ws) = filter.workspace_id {
                if let Ok(file) = self.project_file(ws) {
                    items.extend(self.fold_file(&file));
                }
            } else if let Ok(entries) = fs::read_dir(self.data_home.join("projects")) {
                for entry in entries.flatten() {
                    if let Some(ws) = entry.file_name().to_str()
                        && is_valid_workspace_id(ws)
                        && let Ok(file) = self.project_file(ws)
                    {
                        items.extend(self.fold_file(&file));
                    }
                }
            }
        }
        items
            .into_iter()
            .filter(|item| {
                filter.kind.is_none_or(|k| item.kind == k)
                    && filter.status.is_none_or(|s| item.status == s)
            })
            .collect()
    }

    /// Search effective memory in the requested workspace and its admitted user preferences.
    pub fn search(
        &self,
        workspace_id: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<MemoryItem>, ProjectError> {
        let Some(workspace) = workspace_id else {
            return self.search_items(query, limit, self.visible_search_items(None));
        };
        let Ok(admission) = policy::PolicyGate::open_read(&self.data_home, workspace) else {
            return Ok(Vec::new());
        };
        self.search_admitted(&admission, query, limit)
    }

    pub(crate) fn search_admitted(
        &self,
        admission: &(policy::PolicyGate, policy::EffectiveMemoryPolicy),
        query: &str,
        limit: usize,
    ) -> Result<Vec<MemoryItem>, ProjectError> {
        self.search_admitted_in(admission, query, "", limit)
    }

    pub(crate) fn search_admitted_in(
        &self,
        admission: &(policy::PolicyGate, policy::EffectiveMemoryPolicy),
        query: &str,
        cwd: &str,
        limit: usize,
    ) -> Result<Vec<MemoryItem>, ProjectError> {
        self.search_admitted_at(admission, query, cwd, limit, || {
            parse_iso_ms(&now_iso()).unwrap_or(0)
        })
    }

    fn search_admitted_at(
        &self,
        admission: &(policy::PolicyGate, policy::EffectiveMemoryPolicy),
        query: &str,
        cwd: &str,
        limit: usize,
        now: impl Fn() -> i64,
    ) -> Result<Vec<MemoryItem>, ProjectError> {
        // One private SQLite connection. Other processes cannot change its FTS tables.
        let mut slot = ADMITTED_FTS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (gate, policy) = admission;
        let workspace = policy.workspace_id.as_str();
        if !policy.allows_legacy_read() || !migration::legacy_read_allowed(&self.data_home) {
            *slot = None;
            return Ok(vec![]);
        }
        let mut files = vec![(self.user_file(), MemoryScopeKey::global())];
        if let Ok(path) = self.project_file(workspace) {
            let scope = MemoryScopeKey::project(workspace)
                .map_err(|_| ProjectError::code("INVALID_WORKSPACE"))?;
            files.push((path, scope));
        }
        let epochs = || {
            files
                .iter()
                .map(|(_, scope)| {
                    MemoryGovernance::existing_revocation_epoch(&self.data_home, scope)
                })
                .collect::<Result<Vec<_>, _>>()
        };
        let Ok(before) = epochs() else {
            *slot = None;
            return Ok(vec![]);
        };
        let governance = self.data_home.join("project-runtime");
        // A surviving purge key witnesses a provisioned governance store. Losing the
        // database cannot turn previously revoked records into readable legacy data.
        if before.iter().all(Option::is_none)
            && !fs::symlink_metadata(governance.join("memory-purge.key"))
                .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
        {
            *slot = None;
            return Ok(vec![]);
        }
        let stamp = || {
            let fences = [
                "memory-governance.sqlite",
                "memory-governance.sqlite-wal",
                "memory-format.json",
                "memory-purge.key",
            ]
            .map(|name| governance.join(name));
            CorpusGeneration {
                home: self.data_home.clone(),
                workspace: workspace.into(),
                policy: (
                    policy.policy_epoch,
                    policy.settings_revision.clone(),
                    policy.profile_revision.clone(),
                ),
                epochs: before.clone(),
                sources: files
                    .iter()
                    .map(|(file, _)| file)
                    .chain(&fences)
                    .map(|path| SourceRevision::read(path).ok())
                    .collect(),
            }
        };
        let generation = stamp();
        let stable = || {
            migration::legacy_read_allowed(&self.data_home)
                && epochs().ok().as_ref() == Some(&before)
                && stamp() == generation
                && gate.evaluate(workspace).is_ok_and(|live| {
                    live.admits_epoch(policy.policy_epoch)
                        && live.settings_revision == policy.settings_revision
                        && live.profile_revision == policy.profile_revision
                })
        };
        if let Some((cached, index)) = slot.as_ref()
            && cached == &generation
            && index.valid_at(now())
            && let Ok(rows) = index.query(query, cwd, limit)
            && stable()
            && index.valid_at(now())
        {
            return Ok(rows);
        }
        *slot = None;
        let mut items = Vec::new();
        let mut complete = true;
        for ((path, scope), epoch) in files.iter().zip(&before) {
            let Some(mut rows) = self.read_folded(path, true) else {
                complete &= fs::symlink_metadata(path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
                continue;
            };
            rows.retain(|row| match scope.workspace_id() {
                None => row.scope == "user",
                Some(ws) => row.scope == "project" && row.workspace_id.as_deref() == Some(ws),
            });
            if let Some(epoch) = epoch.filter(|e| *e != 0) {
                let Ok(key) = migration::read_purge_key(&self.data_home) else {
                    return Ok(vec![]);
                };
                let Ok(allowed) = MemoryGovernance::filter_legacy_search(
                    &self.data_home,
                    scope,
                    epoch,
                    &key,
                    rows,
                    crate::matter::memory::legacy_ref,
                ) else {
                    return Ok(vec![]);
                };
                rows = allowed;
            }
            items.extend(rows);
        }
        let mut index = AdmittedIndex::build(items, now())?;
        if before.iter().any(Option::is_some) {
            let mut usage = std::collections::BTreeMap::new();
            for (_, scope) in &files {
                let receipts = MemoryGovernance::existing_retrieval_usage(&self.data_home, scope)
                    .map_err(|e| ProjectError::code(e.as_str()))?;
                for ((id, revision), stats) in receipts {
                    if let Some(row) = index.rows.get(&id)
                        && crate::matter::memory::legacy_ref(row).is_some_and(|r| {
                            r.scope_key == *scope && r.revision.as_str() == revision
                        })
                    {
                        usage.insert(id, stats);
                    }
                }
            }
            index.index.usage = usage;
        }
        let rows = index.query(query, cwd, limit)?;
        if !stable() || !index.valid_at(now()) {
            return Ok(vec![]);
        }
        if complete
            && generation.sources.iter().all(Option::is_some)
            && generation
                .sources
                .iter()
                .take(files.len())
                .flatten()
                .map(SourceRevision::size)
                .sum::<u64>()
                <= 32 * 1024 * 1024
        {
            *slot = Some((generation, index));
        }
        Ok(rows)
    }

    fn legacy_search_projects(
        &self,
        workspace: Option<&str>,
        eligible: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        if workspace.is_some() {
            return Vec::new();
        }
        let Ok(entries) = fs::read_dir(self.data_home.join("projects")) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let scope = entry.file_name().into_string().ok()?;
                (eligible(&scope)
                    && entry.file_type().is_ok_and(|ty| ty.is_dir())
                    && self.project_file(&scope).is_ok_and(|file| file.is_file()))
                .then_some(scope)
            })
            .collect()
    }

    /// Fresh corpus admission for the CLI and Desktop search indexes.
    pub fn visible_search_items(&self, workspace: Option<&str>) -> Vec<MemoryItem> {
        let projects = self.legacy_search_projects(workspace, |_| true);
        let Ok((_gate, policy, additional)) = policy::PolicyGate::open_read_scopes(
            &self.data_home,
            workspace.unwrap_or("global"),
            &projects,
        ) else {
            return Vec::new();
        };
        if !policy.allows_legacy_read() {
            return Vec::new();
        }
        let now = parse_iso_ms(&now_iso()).unwrap_or_default();
        let admitted = |file: &Path, scope: &MemoryScopeKey| -> Option<Vec<MemoryItem>> {
            let epoch = MemoryGovernance::existing_revocation_epoch(&self.data_home, scope).ok()?;
            if epoch.is_none()
                && !fs::symlink_metadata(self.data_home.join("project-runtime/memory-purge.key"))
                    .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
            {
                return None;
            }
            let rows = self
                .read_folded(file, true)?
                .into_iter()
                .filter(|row| {
                    scope.workspace_id() == row.workspace_id.as_deref()
                        && is_effective_memory(row, now)
                })
                .collect();
            if let Some(epoch) = epoch.filter(|epoch| *epoch != 0) {
                let key = migration::read_purge_key(&self.data_home).ok()?;
                return MemoryGovernance::filter_legacy_search(
                    &self.data_home,
                    scope,
                    epoch,
                    &key,
                    rows,
                    crate::matter::memory::legacy_ref,
                )
                .ok();
            }
            Some(rows)
        };
        let mut items = admitted(&self.user_file(), &MemoryScopeKey::global()).unwrap_or_default();
        let mut project = |ws: &str| {
            if let Ok(file) = self.project_file(ws)
                && file.is_file()
                && let Ok(scope) = MemoryScopeKey::project(ws)
                && let Some(rows) = admitted(&file, &scope)
            {
                items.extend(rows);
            }
        };
        if let Some(ws) = workspace {
            project(ws);
        } else {
            for policy in additional {
                project(&policy.workspace_id);
            }
        }
        items
    }

    fn search_items(
        &self,
        query: &str,
        limit: usize,
        items: Vec<MemoryItem>,
    ) -> Result<Vec<MemoryItem>, ProjectError> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        AdmittedIndex::build(items, now_ms)?.query(query, "", limit)
    }

    fn find_visible(
        &self,
        workspace_id: &str,
        id: &str,
    ) -> Result<(PathBuf, MemoryItem), ProjectError> {
        if !is_valid_workspace_id(workspace_id) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        let id = id.trim();
        if id.is_empty() || id.len() > 200 {
            return Err(ProjectError::code("INVALID_INPUT"));
        }
        let user_path = self.user_file();
        if let Some(item) = self
            .fold_file(&user_path)
            .into_iter()
            .find(|item| item.id == id && item.scope == "user")
        {
            return Ok((user_path, item));
        }
        let project_path = self.project_file(workspace_id)?;
        if let Some(item) = self.fold_file(&project_path).into_iter().find(|item| {
            item.id == id
                && item.scope == "project"
                && item.workspace_id.as_deref() == Some(workspace_id)
        }) {
            return Ok((project_path, item));
        }
        Err(ProjectError::code("NOT_FOUND"))
    }

    fn sync_index_item(&self, workspace_id: Option<&str>, item: &MemoryItem) {
        if let Ok(idx_path) = self.index_file(workspace_id)
            && let Ok(idx) = MemoryIndex::open(&idx_path)
        {
            if item.status == "active" && item.needs_reverify != Some(true) {
                let _ = idx.upsert(item);
            } else {
                let _ = idx.remove(&item.id);
            }
        }
    }

    /// Toggle `pinned` on an active memory item visible to `workspace_id`.
    pub fn set_pinned(
        &self,
        workspace_id: &str,
        id: &str,
        pinned: bool,
    ) -> Result<MemoryItem, ProjectError> {
        let _writer = migration::legacy_write_guard(&self.data_home)?;
        let (file, mut current) = self.find_visible(workspace_id, id)?;
        if current.status != "active" {
            return Err(ProjectError::code("NOT_FOUND"));
        }
        if current.pinned == pinned {
            return Ok(current);
        }
        current.pinned = pinned;
        current.updated_at = now_iso();
        self.append_item(&file, &current)?;
        self.sync_index_item(Some(workspace_id), &current);
        Ok(current)
    }

    /// Tombstone any visible (`user` or matching `project`) memory item. Returns `(item, already_forgotten)`.
    pub fn forget_visible(
        &self,
        workspace_id: &str,
        id: &str,
        reason: &str,
    ) -> Result<(MemoryItem, bool), ProjectError> {
        let _writer = migration::legacy_write_guard(&self.data_home)?;
        let trimmed: String = reason.trim().chars().take(REASON_MAX).collect();
        if trimmed.is_empty() {
            return Err(ProjectError::code("INVALID_INPUT"));
        }
        if memory_secret_reason(&trimmed).is_some() {
            return Err(ProjectError::code("sensitive"));
        }
        let (file, mut current) = self.find_visible(workspace_id, id)?;
        if current.status == "forgotten" {
            return Ok((current, true));
        }
        current.status = "forgotten".to_owned();
        current.forget_reason = Some(trimmed);
        current.updated_at = now_iso();
        self.append_item(&file, &current)?;
        self.sync_index_item(Some(workspace_id), &current);
        Ok((current, false))
    }

    /// Restore a non-conflicted memory item to active status (re-running conflict checks).
    /// Returns `(item, already_active)`.
    pub fn restore(
        &self,
        workspace_id: &str,
        id: &str,
    ) -> Result<(MemoryItem, bool), ProjectError> {
        let _writer = migration::legacy_write_guard(&self.data_home)?;
        let (file, mut current) = self.find_visible(workspace_id, id)?;
        if current.status == "conflicted" {
            return Err(ProjectError::code("CONFLICT_CHOICE_REQUIRED"));
        }
        if current.status == "active" {
            return Ok((current, true));
        }
        let at = now_iso();
        current.status = "active".to_owned();
        current.forget_reason = None;
        current.updated_at = at.clone();
        let existing = self.fold_file(&file);
        self.apply_conflict_decision(&file, &existing, &mut current, &at)?;
        self.append_item(&file, &current)?;
        self.sync_index_item(Some(workspace_id), &current);
        Ok((current, false))
    }

    /// Resolve a memory conflict group in favor of `id`, superseding sibling conflicted items.
    /// Returns `(item, already_resolved)`.
    pub fn resolve_conflict(
        &self,
        workspace_id: &str,
        id: &str,
    ) -> Result<(MemoryItem, bool), ProjectError> {
        let _writer = migration::legacy_write_guard(&self.data_home)?;
        let (file, mut current) = self.find_visible(workspace_id, id)?;
        if current.status == "active" {
            return Ok((current, true));
        }
        if current.status != "conflicted" {
            return Err(ProjectError::code("NOT_CONFLICTED"));
        }
        let Some(ref conflict_id) = current.conflict_id else {
            return Err(ProjectError::code("NOT_CONFLICTED"));
        };
        let conflict_id = conflict_id.clone();
        let at = now_iso();
        let existing = self.fold_file(&file);
        for other in existing {
            if other.id != current.id
                && other.status == "conflicted"
                && other.conflict_id.as_deref() == Some(conflict_id.as_str())
            {
                let mut superseded = other;
                superseded.status = "forgotten".to_owned();
                superseded.forget_reason = Some("conflict_choice".to_owned());
                superseded.superseded_by = Some(current.id.clone());
                superseded.updated_at = at.clone();
                self.append_item(&file, &superseded)?;
                self.sync_index_item(Some(workspace_id), &superseded);
            }
        }
        current.status = "active".to_owned();
        current.conflict_id = None;
        current.conflicts_with = None;
        current.updated_at = at;
        self.append_item(&file, &current)?;
        self.sync_index_item(Some(workspace_id), &current);
        Ok((current, false))
    }

    /// Append a stated revision to the same identity, retaining the original source references.
    /// Returns `(new_item, revoked_id)`.
    pub fn revise_stated(
        &self,
        workspace_id: &str,
        id: &str,
        text: &str,
    ) -> Result<(MemoryItem, String), ProjectError> {
        let _writer = migration::legacy_write_guard(&self.data_home)?;
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.chars().count() > TEXT_MAX {
            return Err(ProjectError::code("INVALID_INPUT"));
        }
        if memory_secret_reason(trimmed).is_some() {
            return Err(ProjectError::code("sensitive"));
        }
        let (file, current) = self.find_visible(workspace_id, id)?;
        if current.status != "active" {
            return Err(ProjectError::code("NOT_FOUND"));
        }
        let revoked_id = current.id.clone();
        if current.text == trimmed {
            return Ok((current, revoked_id));
        }
        self.retire_version(&current, "edit")?;

        let mut record = current;
        record.text = trimmed.to_owned();
        record.updated_at = now_iso();
        record.trust = "stated".into();
        let edit = format!("edit:{}", record.id);
        if !record.source_refs.contains(&edit) {
            if record.source_refs.len() == REF_COUNT_MAX {
                record.source_refs.remove(0);
            }
            record.source_refs.push(edit);
        }
        record.extra.insert(
            "revision".into(),
            serde_json::json!(peer_protocol::memory::MemoryRevision::from_bytes(
                record.text.as_bytes()
            )),
        );
        self.append_item(&file, &record)?;
        self.sync_index_item(Some(workspace_id), &record);
        Ok((record, revoked_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn shadow_memory_governed_fts_generation() {
        use peer_protocol::memory::{MemoryErrorCode, MemoryRef, MemoryRevision};
        use serde_json::json;
        use std::time::Instant;
        let dir = tempdir().unwrap();
        let store = MemoryStore::new(dir.path());
        let ws = "ws-1";
        let at = "2026-10-01T00:00:00Z";
        let file = store.project_file(ws).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let make = |i: usize| json!({"id":format!("m{i}"), "workspaceId": ws, "scope":"project", "kind":"fact", "text": format!("测试 memory {i}"), "trust":"verified", "sourceRefs":["source"], "status":"active","createdAt":at,"updatedAt":at});
        let mut bytes = Vec::new();
        for i in 0..2000 {
            let mut row = make(i);
            if i == 0 {
                row["needsReverify"] = json!(true);
            }
            if i == 1 {
                row["expiresAt"] = json!(at);
            }
            writeln!(&mut bytes, "{row}").unwrap();
        }
        fs::write(&file, &bytes).unwrap();
        let mut user = make(123);
        user["scope"] = json!("user");
        user["kind"] = json!("preference");
        user.as_object_mut().unwrap().remove("workspaceId");
        user["text"] = json!("user-only trigger");
        fs::create_dir_all(store.user_file().parent().unwrap()).unwrap();
        fs::write(store.user_file(), user.to_string()).unwrap();
        let admission = policy::PolicyGate::open(dir.path(), ws).unwrap();
        let scope = MemoryScopeKey::project(ws).unwrap();
        let oracle = |q: &str| {
            let mut corpus = store.fold_file(&store.user_file());
            let mut project = store.read_folded(&file, true).unwrap();
            if let Some(epoch) = MemoryGovernance::existing_revocation_epoch(dir.path(), &scope)
                .unwrap()
                .filter(|e| *e != 0)
            {
                project = MemoryGovernance::filter_legacy_search(
                    dir.path(),
                    &scope,
                    epoch,
                    &migration::read_purge_key(dir.path()).unwrap(),
                    project,
                    crate::matter::memory::legacy_ref,
                )
                .unwrap();
            }
            corpus.extend(project);
            store.search_items(q, 5, corpus).unwrap()
        };
        let fast = |q: &str| store.search_admitted(&admission, q, 5).unwrap();
        let query = "1999";
        let t = Instant::now();
        let expected = oracle(query);
        let full = t.elapsed();
        assert_eq!(expected.len(), 1);
        let t = Instant::now();
        assert_eq!(fast(query), expected);
        let cold = t.elapsed();
        let t = Instant::now();
        for _ in 0..30 {
            assert_eq!(fast(query), expected);
        }
        let warm = t.elapsed() / 30;
        eprintln!("memory N=2000+1 full={full:?} cold={cold:?} warm={warm:?}");
        let mut corpus = store.fold_file(&store.user_file());
        corpus.extend(store.fold_file(&file));
        let query_time = parse_iso_ms(&now_iso()).unwrap();
        corpus.retain(|row| is_effective_memory(row, query_time));
        let built = AdmittedIndex::build(corpus.clone(), query_time).unwrap();
        let t = Instant::now();
        for _ in 0..5 {
            built.index.rebuild(&corpus).unwrap();
            assert_eq!(built.query(query, "", 5).unwrap(), expected);
        }
        let sql_full = t.elapsed() / 5;
        let t = Instant::now();
        for _ in 0..100 {
            assert_eq!(built.query(query, "", 5).unwrap(), expected);
        }
        let sql_warm = t.elapsed() / 100;
        eprintln!(
            "memory SQL N={} rebuild+query={sql_full:?} query={sql_warm:?}",
            corpus.len()
        );
        for q in ["测试", "测试 1999", "user-only", "nonexistent"] {
            assert_eq!(fast(q), oracle(q));
        }
        assert_eq!(fast("user-only")[0].workspace_id.as_deref(), Some(ws));
        // A damaged disposable index retries the full admitted build.
        if let Some((_, built)) = ADMITTED_FTS.get().unwrap().lock().unwrap().as_ref() {
            built.index.damage_fixture();
        }
        assert_eq!(fast(query), expected);
        let db = migration::open_memory_governance(dir.path()).unwrap();
        db.revoke(
            &MemoryRef {
                scope_key: scope.clone(),
                id: "m1999".into(),
                revision: MemoryRevision::from_bytes(b"r1"),
            },
            MemoryErrorCode::Revoked,
            "test",
            &|| false,
        )
        .unwrap();
        for q in ["1999", "1998"] {
            assert_eq!(fast(q), oracle(q));
        }
        assert!(fast("1999").is_empty());
        db.mark_purged(&scope, "m1998", &|| false).unwrap();
        assert!(oracle("1998").is_empty());
        assert_eq!(fast("1998"), oracle("1998"));
        assert_eq!(fs::read(&file).unwrap(), bytes);
        // A different physical database can have the same numeric epoch.
        let replacement = tempdir().unwrap();
        let key = migration::read_purge_key(dir.path()).unwrap();
        let other = MemoryGovernance::open(replacement.path(), key).unwrap();
        other.mark_purged(&scope, "m1996", &|| false).unwrap();
        other.mark_purged(&scope, "m1995", &|| false).unwrap();
        assert_eq!(
            db.revocation_epoch(&scope).unwrap(),
            other.revocation_epoch(&scope).unwrap()
        );
        assert_eq!(fast("1996").len(), 1);
        let db_name = "project-runtime/memory-governance.sqlite";
        drop(other);
        drop(db);
        fs::rename(replacement.path().join(db_name), dir.path().join(db_name)).unwrap();
        assert_eq!(fast("1996"), oracle("1996"));
        assert!(fast("1996").is_empty());
        let mut changed = make(1997);
        changed["needsReverify"] = json!(true);
        writeln!(
            OpenOptions::new().append(true).open(&file).unwrap(),
            "{changed}"
        )
        .unwrap();
        assert_eq!(fast("1997"), oracle("1997"));
        assert!(fast("1997").is_empty());
        assert_eq!(fast("1994").len(), 1);
        writeln!(
            OpenOptions::new().append(true).open(&file).unwrap(),
            "{}",
            json!({"id":"m1994","status":"deleted"})
        )
        .unwrap();
        assert!(oracle("1994").is_empty());
        assert_eq!(fast("1994"), oracle("1994"));
        fs::remove_file(dir.path().join(db_name)).unwrap();
        assert!(fast("1996").is_empty());
    }

    #[test]
    fn shadow_memory_expiry_and_disabled_policy() {
        let dir = tempdir().unwrap();
        let store = MemoryStore::new(dir.path());
        let file = store.project_file("ws-1").unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let at = "2026-12-01T00:00:00Z";
        let row = serde_json::json!({"id":"expires","workspaceId":"ws-1","scope":"project","kind":"fact","text":"boundary","trust":"verified","sourceRefs":["src"],"status":"active","createdAt":at,"updatedAt":at,"expiresAt":at});
        fs::write(&file, row.to_string()).unwrap();
        let admission = policy::PolicyGate::open(dir.path(), "ws-1").unwrap();
        let t = parse_iso_ms(at).unwrap();
        for time in [t - 1, t - 1, t, t + 1, t - 1] {
            let actual = store
                .search_admitted_at(&admission, "boundary", "", 1, || time)
                .unwrap();
            let expected: Vec<_> = store
                .fold_file(&file)
                .into_iter()
                .filter(|r| is_effective_memory(r, time))
                .collect();
            assert_eq!(actual, expected);
        }
        let mut active = row;
        active.as_object_mut().unwrap().remove("expiresAt");
        fs::write(&file, active.to_string()).unwrap();
        assert_eq!(
            store
                .search_admitted(&admission, "boundary", 1)
                .unwrap()
                .len(),
            1
        );
        fs::write(
            dir.path().join("settings.json"),
            br#"{"memory":{"enabled":false}}"#,
        )
        .unwrap();
        assert!(
            store
                .search_admitted(&admission, "boundary", 1)
                .unwrap()
                .is_empty()
        );
        drop(admission);
        assert!(
            store
                .search(Some("ws-1"), "boundary", 1)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn memory_secret_rejection_fts_trigram_chinese_search_and_forget_work() {
        let dir = tempdir().unwrap();
        let store = MemoryStore::new(dir.path());

        // Secrets are strictly rejected without persisting.
        let err = store
            .write(&WriteMemoryRequest {
                scope: "project",
                workspace_id: Some("ws-1"),
                kind: "fact",
                text: "API token is sk-1234567890abcdefghijklmnop",
                trust: "stated",
                source_refs: vec!["msg-1".into()],
                pinned: false,
                anchor_message_id: Some("msg-1"),
                expires_at: None,
                topic_key: None,
                topic_value: None,
                file_anchors: None,
            })
            .unwrap_err();
        assert_eq!(err.code, "sensitive");

        let saved = store
            .write(&WriteMemoryRequest {
                scope: "project",
                workspace_id: Some("ws-1"),
                kind: "decision",
                text: "原生 CLI 全面使用 Rust 与 Ratatui 实现有界内存",
                trust: "verified",
                source_refs: vec!["ev-1".into()],
                pinned: true,
                anchor_message_id: Some("msg-2"),
                expires_at: None,
                topic_key: Some("cli.stack"),
                topic_value: Some("rust-ratatui"),
                file_anchors: None,
            })
            .unwrap();

        // Chinese substring search via SQLite FTS5 trigram AND <3 char LIKE fallback.
        let hits_cjk = store.search(Some("ws-1"), "有界内存", 10).unwrap();
        assert_eq!(hits_cjk.len(), 1);
        assert_eq!(hits_cjk[0].id, saved.id);

        let hits_short = store.search(Some("ws-1"), "原生", 10).unwrap();
        assert_eq!(hits_short.len(), 1);

        // Forget tombstones the item.
        store
            .forget("project", Some("ws-1"), &saved.id, Some("obsolete"))
            .unwrap();
        assert!(
            store
                .search(Some("ws-1"), "有界内存", 10)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn desktop_parity_pin_forget_restore_conflict_resolve_and_revise_stated() {
        let dir = tempdir().unwrap();
        let store = MemoryStore::new(dir.path());

        let item = store
            .write(&WriteMemoryRequest {
                scope: "project",
                workspace_id: Some("ws-1"),
                kind: "fact",
                text: "登录页在 src/login.tsx",
                trust: "stated",
                source_refs: vec!["m-user".into()],
                pinned: false,
                anchor_message_id: Some("m-user"),
                expires_at: None,
                topic_key: None,
                topic_value: None,
                file_anchors: None,
            })
            .unwrap();

        // Workspace isolation blocks cross-workspace mutations.
        assert_eq!(
            store.set_pinned("ws-2", &item.id, true).unwrap_err().code,
            "NOT_FOUND"
        );

        let pinned = store.set_pinned("ws-1", &item.id, true).unwrap();
        assert!(pinned.pinned);
        let unpinned = store.set_pinned("ws-1", &item.id, false).unwrap();
        assert!(!unpinned.pinned);

        assert_eq!(
            store
                .forget_visible("ws-1", &item.id, "api_key=sk-1234567890abcdef")
                .unwrap_err()
                .code,
            "sensitive"
        );
        let (forgotten, already) = store.forget_visible("ws-1", &item.id, "用户撤销").unwrap();
        assert!(!already);
        assert_eq!(forgotten.status, "forgotten");
        assert_eq!(forgotten.forget_reason.as_deref(), Some("用户撤销"));
        let (_, already2) = store.forget_visible("ws-1", &item.id, "用户撤销").unwrap();
        assert!(already2);

        let (restored, already_active) = store.restore("ws-1", &item.id).unwrap();
        assert!(!already_active);
        assert_eq!(restored.status, "active");
        assert!(restored.forget_reason.is_none());

        let (revised, revoked_id) = store
            .revise_stated("ws-1", &item.id, "登录页在 src/auth/login.tsx")
            .unwrap();
        assert_eq!(revoked_id, item.id);
        assert_eq!(revised.trust, "stated");
        assert_eq!(
            revised.source_refs,
            vec!["m-user".to_string(), format!("edit:{}", item.id)]
        );
        assert_eq!(revised.id, item.id);
        assert_eq!(store.get(Some("ws-1"), &item.id).unwrap().status, "active");

        // Seed a TS-shaped conflict pair (same timestamp -> conflicted) and resolve it.
        let project_file = store.project_file("ws-1").unwrap();
        let conflicted_a = serde_json::json!({
            "id": "mem-a",
            "scope": "project",
            "kind": "fact",
            "text": "A",
            "trust": "verified",
            "sourceRefs": ["ev1"],
            "pinned": false,
            "status": "conflicted",
            "confirmedCount": 1,
            "createdAt": "2026-10-01T00:00:00.000Z",
            "updatedAt": "2026-10-01T00:00:00.000Z",
            "workspaceId": "ws-1",
            "topicKey": "choice",
            "topicValue": "a",
            "conflictId": "memory:mem-a",
            "conflictsWith": ["mem-b"]
        });
        let conflicted_b = serde_json::json!({
            "id": "mem-b",
            "scope": "project",
            "kind": "fact",
            "text": "B",
            "trust": "verified",
            "sourceRefs": ["ev2"],
            "pinned": false,
            "status": "conflicted",
            "confirmedCount": 1,
            "createdAt": "2026-10-01T00:00:00.000Z",
            "updatedAt": "2026-10-01T00:00:00.000Z",
            "workspaceId": "ws-1",
            "topicKey": "choice",
            "topicValue": "b",
            "conflictId": "memory:mem-a",
            "conflictsWith": ["mem-a"]
        });
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&project_file)
            .and_then(|mut f| writeln!(f, "{conflicted_a}\n{conflicted_b}"))
            .unwrap();

        assert_eq!(
            store.restore("ws-1", "mem-a").unwrap_err().code,
            "CONFLICT_CHOICE_REQUIRED"
        );
        assert_eq!(
            store.resolve_conflict("ws-2", "mem-b").unwrap_err().code,
            "NOT_FOUND"
        );
        let (winner, already_resolved) = store.resolve_conflict("ws-1", "mem-b").unwrap();
        assert!(!already_resolved);
        assert_eq!(winner.status, "active");
        assert!(winner.conflict_id.is_none());
        assert_eq!(
            store.get(Some("ws-1"), "mem-a").unwrap().status,
            "forgotten"
        );
    }
}
