//! Local-user erasure coordinator. The permanent identity fence precedes
//! every destructive step, so retry can finish after an interrupted rewrite.
use super::{MemoryFilter, MemoryStore, migration, policy::EffectiveMemoryPolicy};
use crate::{ProjectError, atomic_write_guarded, bot_memory_scope, now_iso, parse_iso_ms};
use peer_protocol::memory::{MemoryErrorCode, MemoryPurgeCommand, MemoryRevision};
use peer_store::{
    memory_markdown::MemoryMarkdown,
    memory_migration_io::{
        MemoryMigrationLock, open_memory_source, protect_memory_file, publish_memory_archive,
        sync_memory_directory,
    },
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};

fn err(e: MemoryErrorCode) -> ProjectError {
    ProjectError::code(e.as_str())
}
fn blocked() -> ProjectError {
    ProjectError::code("purge_blocked")
}

pub fn run(
    home: &Path,
    project: &Path,
    policy: &EffectiveMemoryPolicy,
    params: &Value,
) -> Result<Value, ProjectError> {
    let command: MemoryPurgeCommand =
        serde_json::from_value(params.clone()).map_err(|_| ProjectError::code("invalid_input"))?;
    let id = command.id.as_str();
    if !command.confirmed {
        return Err(ProjectError::code("confirmation_required"));
    }
    let scope = bot_memory_scope(home, &policy.workspace_id)?;
    let directory = migration::device_directory(home, "project-runtime/.memory-upgrade")?;
    let lock = MemoryMigrationLock::acquire(&directory)?;
    let status = migration::memory_root_status(home);
    if !matches!(
        status,
        migration::MemoryRootStatus::Legacy | migration::MemoryRootStatus::Published
    ) {
        return Err(blocked());
    }
    let legacy = status == migration::MemoryRootStatus::Legacy;
    let db = migration::open_memory_governance(home)?;
    let md = MemoryMarkdown::open(
        home,
        scope.clone(),
        scope.workspace_id().map(|_| project),
        &db,
    )
    .map_err(err)?;
    let base = scope
        .workspace_id()
        .map_or_else(|| "memory".to_owned(), |ws| format!("projects/{ws}/memory"));
    let mut sources = Vec::new();
    if !db.is_purged(&scope, id).map_err(err)? {
        let revision = if legacy {
            MemoryStore::new(home)
                .list(&MemoryFilter {
                    scope: Some(if scope.workspace_id().is_some() {
                        "project"
                    } else {
                        "user"
                    }),
                    workspace_id: Some(&policy.workspace_id),
                    kind: None,
                    status: None,
                })
                .into_iter()
                .find(|i| i.id == id && i.workspace_id.as_deref() == scope.workspace_id())
                .map(|i| (MemoryRevision::from_bytes(i.text.as_bytes()), i.source_refs))
        } else {
            md.stored_identity(id).map_err(err)?
        };
        let (current, source_refs) = revision.ok_or_else(|| ProjectError::code("not_found"))?;
        sources = source_refs;
        if command.expected_revision.as_ref() != Some(&current) {
            return Err(ProjectError::code("revision_conflict"));
        }
    }
    let now = parse_iso_ms(&now_iso()).ok_or_else(blocked)?;
    for sub in ["", "/_legacy/rc46", "/_legacy/.rc46-detached"] {
        let path = migration::checked_path(home, &format!("{base}{sub}/items.jsonl"))?;
        visit_rows(&path, |row| {
            if row["id"] == id {
                sources.extend(
                    row["sourceRefs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned),
                );
            }
        })?;
    }
    sources.sort();
    sources.dedup();
    db.begin_purge(&scope, id, now, &sources).map_err(err)?;
    let receipt = crate::matter::MatterService::new(home)
        .erase_memory(&scope, id)
        .map_err(|_| blocked())?;
    if !receipt.covered {
        return Ok(
            json!({"status":"blocked","code":"purge_blocked","covered":false,"reason":receipt.blocked_reason,"matter":receipt}),
        );
    }
    for sub in ["", "/_legacy/rc46", "/_legacy/.rc46-detached"] {
        let log = |name: &str| migration::checked_path(home, &format!("{base}{sub}/{name}"));
        let candidates = log("candidates.jsonl")?;
        let mut keys = std::collections::BTreeSet::new();
        let mut episodes = std::collections::BTreeSet::new();
        visit_rows(&candidates, |row| {
            if row["memoryId"] == id {
                keys.extend(row["key"].as_str().map(str::to_owned));
                episodes.extend(
                    row["episodeIds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned),
                );
            }
        })?;
        let archive = !sub.is_empty();
        scrub_log(&log("episodes.jsonl")?, archive, |row| {
            row["id"].as_str().is_some_and(|ep| episodes.contains(ep))
                || [row["id"].as_str(), row["anchorMessageId"].as_str()]
                    .into_iter()
                    .flatten()
                    .any(|s| sources.iter().any(|source| source == s))
        })?;
        scrub_log(&candidates, archive, |row| {
            row["memoryId"] == id || row["key"].as_str().is_some_and(|key| keys.contains(key))
        })?;
        scrub_log(&log("snapshots.jsonl")?, archive, |row| {
            let items = row["items"].as_array();
            if let Some(items) = items.filter(|items| !items.is_empty()) {
                items.iter().any(|item| {
                    item["id"] == id
                        && item["scope"]
                            == if scope.workspace_id().is_some() {
                                "project"
                            } else {
                                "user"
                            }
                })
            } else {
                row["itemIds"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|value| value == id))
            }
        })?;
        scrub_log(&log("items.jsonl")?, archive, |row| row["id"] == id)?;
    }
    if scope.workspace_id().is_none() {
        let projects = migration::checked_path(home, "projects")?;
        if projects.try_exists().map_err(|_| blocked())? {
            for entry in fs::read_dir(projects).map_err(|_| blocked())? {
                let entry = entry.map_err(|_| blocked())?;
                let workspace = entry.file_name();
                let Some(ws) = workspace
                    .to_str()
                    .filter(|s| crate::is_valid_workspace_id(s))
                else {
                    continue;
                };
                for sub in ["", "/_legacy/rc46", "/_legacy/.rc46-detached"] {
                    let path = migration::checked_path(
                        home,
                        &format!("projects/{ws}/memory{sub}/snapshots.jsonl"),
                    )?;
                    scrub_log(&path, !sub.is_empty(), |row| {
                        row["items"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|item| item["id"] == id && item["scope"] == "user")
                    })?;
                }
            }
        }
    }
    md.erase_topic(id, now).map_err(err)?;
    // Release any cached FTS connection before unlinking backing files so Windows
    // never blocks removal with a sharing violation.
    if let Some(slot) = super::ADMITTED_FTS.get() {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    // The compatibility index can contain both scopes. It is a disposable
    // cache; discard every backing file while the Legacy writer gate is held.
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let path = migration::checked_path(
            home,
            &format!("cache/memory-index/memory-index.sqlite{suffix}"),
        )?;
        if path.exists() {
            fs::remove_file(&path).map_err(|_| blocked())?;
            sync_memory_directory(path.parent().ok_or_else(blocked)?).map_err(|_| blocked())?;
        }
    }
    lock.check(&directory)?;
    db.finish_purge(&scope, id).map_err(err)?;
    Ok(json!({"ok":true,"status":"purged","id":id}))
}

fn read_log(path: &Path) -> Result<String, ProjectError> {
    if !path.try_exists().map_err(|_| blocked())? || migration::has_fence(path)? {
        return Ok(String::new());
    }
    let mut source = open_memory_source(path).map_err(|_| blocked())?;
    let mut raw = String::new();
    source.read_to_string(&mut raw).map_err(|_| blocked())?;
    Ok(raw)
}

fn visit_rows(path: &Path, mut visit: impl FnMut(&Value)) -> Result<(), ProjectError> {
    for line in read_log(path)?
        .lines()
        .filter(|line| !line.trim().is_empty())
    {
        visit(&serde_json::from_str(line).map_err(|_| blocked())?);
    }
    Ok(())
}

fn scrub_log(
    path: &Path,
    archive: bool,
    remove: impl Fn(&Value) -> bool,
) -> Result<(), ProjectError> {
    let raw = read_log(path)?;
    let mut bytes = Vec::new();
    for line in raw.split_inclusive('\n') {
        if !line.trim().is_empty() {
            let row: Value = serde_json::from_str(line).map_err(|_| blocked())?;
            if remove(&row) {
                continue;
            }
        }
        bytes.extend_from_slice(line.as_bytes());
    }
    let changed = bytes != raw.as_bytes();
    if changed {
        let validate = || -> io::Result<()> {
            let mut observed = Vec::new();
            open_memory_source(path)?
                .take(raw.len() as u64 + 1)
                .read_to_end(&mut observed)?;
            if observed != raw.as_bytes() {
                return Err(io::Error::other("memory log changed during erasure"));
            }
            Ok(())
        };
        if archive {
            let dir = path.parent().ok_or_else(blocked)?;
            let mut draft = tempfile::NamedTempFile::new_in(dir).map_err(|_| blocked())?;
            draft.write_all(&bytes).map_err(|_| blocked())?;
            publish_memory_archive(path, draft, validate).map_err(|error| {
                ProjectError::new("purge_blocked", format!("archive publication: {error}"))
            })?;
        } else {
            atomic_write_guarded(path, &bytes, || validate().map_err(|_| blocked()))?;
        }
    } else if archive && path.try_exists().map_err(|_| blocked())? {
        // A prior attempt may have published the clean bytes before protecting them.
        protect_memory_file(path).map_err(|_| blocked())?;
    }
    if changed {
        sync_memory_directory(path.parent().ok_or_else(blocked)?).map_err(|_| blocked())?;
        if fs::read(path).map_err(|_| blocked())? != bytes {
            return Err(blocked());
        }
    }
    Ok(())
}

/// Retry durable local-user requests even when passive learning is disabled.
pub(crate) fn has_due_work(home: &Path, ws: &str) -> Result<bool, ProjectError> {
    use peer_store::memory_governance::MemoryGovernance;
    let scope = bot_memory_scope(home, ws)?;
    Ok(!MemoryGovernance::pending_purges(home, &scope)
        .map_err(err)?
        .is_empty()
        || MemoryGovernance::requires_purge_compaction(home, &scope).map_err(err)?)
}

pub(crate) fn resume(
    home: &Path,
    project: &Path,
    policy: &EffectiveMemoryPolicy,
) -> Result<(), ProjectError> {
    let scope = bot_memory_scope(home, &policy.workspace_id)?;
    for id in peer_store::memory_governance::MemoryGovernance::pending_purges(home, &scope)
        .map_err(err)?
    {
        run(home, project, policy, &json!({"id":id,"confirmed":true}))?;
    }
    if peer_store::memory_governance::MemoryGovernance::requires_purge_compaction(home, &scope)
        .map_err(err)?
    {
        migration::open_memory_governance(home)?
            .compact_purges(&scope)
            .map_err(err)?;
    }
    Ok(())
}
