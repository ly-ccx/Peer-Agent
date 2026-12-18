//! Project registry: stable `workspaceId` per workspace in `projects/registry.json`.
//!
//! Matches `packages/runtime-node/src/project-registry.mjs` (ADR 85 §6 & RC03).
//! `diagnostic_snapshot` is strictly read-only and never backs up or mutates disk.

use crate::{
    BotProfileStore, ProjectError, atomic_write_guarded, is_uuid_v4, is_valid_workspace_id, now_iso,
};
use peer_store::DirectoryLock;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

const MAX_REGISTRY_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRegistryEntry {
    pub workspace_id: String,
    pub path: String,
    pub real_path: String,
    pub created_at: String,
    pub previous_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_alias: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegistryDocument {
    schema_version: u32,
    projects: Vec<ProjectRegistryEntry>,
}

impl RegistryDocument {
    fn empty() -> Self {
        Self {
            schema_version: 1,
            projects: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreallocatedWorkspaceId<'a> {
    Global(&'a str),
    Managed(&'a str),
}

pub struct ProjectRegistry {
    file_path: PathBuf,
}

fn normalize_path(value: &str) -> Option<String> {
    let mut trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    while trimmed.len() > 1 && (trimmed.ends_with('/') || trimmed.ends_with('\\')) {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn resolve_real_path(folder: &str) -> String {
    fs::canonicalize(folder)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| folder.to_owned())
}

fn validate_document(doc: RegistryDocument) -> Option<RegistryDocument> {
    if doc.schema_version != 1 {
        return None;
    }
    let mut ids = HashSet::new();
    let mut paths = HashSet::new();
    let mut entries = Vec::with_capacity(doc.projects.len());
    for entry in doc.projects {
        if !is_uuid_v4(&entry.workspace_id)
            || entry.path.is_empty()
            || entry.real_path.is_empty()
            || entry.created_at.is_empty()
        {
            return None;
        }
        if let Some(ref alias) = entry.remote_alias
            && !is_valid_workspace_id(alias)
        {
            return None;
        }
        if !ids.insert(entry.workspace_id.clone()) || !paths.insert(entry.path.clone()) {
            return None;
        }
        entries.push(entry);
    }
    Some(RegistryDocument {
        schema_version: 1,
        projects: entries,
    })
}

impl ProjectRegistry {
    /// Points at `<data_home>/projects/registry.json`. Performs no disk I/O on construction.
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        Self {
            file_path: data_home.as_ref().join("projects").join("registry.json"),
        }
    }

    pub fn from_file(file_path: impl AsRef<Path>) -> Self {
        Self {
            file_path: file_path.as_ref().to_path_buf(),
        }
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// Strictly read-only snapshot (ADR 85 RC03). Missing returns empty vec; corrupt
    /// returns `CORRUPT_REGISTRY` without backing up, repairing, or creating directories.
    pub fn diagnostic_snapshot(&self) -> Result<Vec<ProjectRegistryEntry>, ProjectError> {
        let meta = match fs::metadata(&self.file_path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(ProjectError::code("CORRUPT_REGISTRY")),
        };
        if !meta.is_file() || meta.len() > MAX_REGISTRY_BYTES {
            return Err(ProjectError::code("CORRUPT_REGISTRY"));
        }
        let raw = fs::read_to_string(&self.file_path)
            .map_err(|_| ProjectError::code("CORRUPT_REGISTRY"))?;
        let parsed: RegistryDocument =
            serde_json::from_str(&raw).map_err(|_| ProjectError::code("CORRUPT_REGISTRY"))?;
        let valid =
            validate_document(parsed).ok_or_else(|| ProjectError::code("CORRUPT_REGISTRY"))?;
        Ok(valid.projects)
    }

    /// Reuse the validated paths across detail requests for the same registry revision.
    pub(crate) fn paths(&self) -> Result<Arc<HashMap<String, String>>, ProjectError> {
        type Cached = (
            PathBuf,
            peer_store::SourceRevision,
            Arc<HashMap<String, String>>,
        );
        static PATHS: OnceLock<Mutex<Option<Cached>>> = OnceLock::new();
        let mut slot = PATHS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let revision = peer_store::SourceRevision::read(&self.file_path).ok();
        if let Some((path, stamp, paths)) = &*slot
            && path == &self.file_path
            && Some(stamp) == revision.as_ref()
        {
            return Ok(Arc::clone(paths));
        }
        *slot = None;
        let paths = Arc::new(
            self.diagnostic_snapshot()?
                .into_iter()
                .map(|entry| (entry.workspace_id, entry.path))
                .collect(),
        );
        if let Some(stamp) = revision
            && peer_store::SourceRevision::read(&self.file_path).as_ref() == Ok(&stamp)
        {
            *slot = Some((self.file_path.clone(), stamp, Arc::clone(&paths)));
        }
        Ok(paths)
    }

    /// Read-only remote aliases for `workspace_id`. Never writes or repairs disk.
    pub fn read_remote_aliases(&self, workspace_id: &str) -> Vec<String> {
        if !is_valid_workspace_id(workspace_id) {
            return Vec::new();
        }
        let Ok(entries) = self.diagnostic_snapshot() else {
            return Vec::new();
        };
        entries
            .into_iter()
            .find(|e| e.workspace_id == workspace_id)
            .and_then(|e| e.remote_alias)
            .filter(|a| is_valid_workspace_id(a) && a != workspace_id)
            .into_iter()
            .collect()
    }

    pub(crate) fn lock(&self) -> Result<DirectoryLock, ProjectError> {
        let parent = self
            .file_path
            .parent()
            .ok_or_else(|| ProjectError::code("INVALID_PATH"))?;
        fs::create_dir_all(parent)
            .map_err(|error| ProjectError::new("IO_ERROR", error.to_string()))?;
        let parent = fs::canonicalize(parent)
            .map_err(|error| ProjectError::new("IO_ERROR", error.to_string()))?;
        let file = parent.join(
            self.file_path
                .file_name()
                .ok_or_else(|| ProjectError::code("INVALID_PATH"))?,
        );
        Ok(DirectoryLock::acquire_recoverable(
            &file,
            Duration::from_secs(5),
            None,
        )?)
    }

    fn data_home(&self) -> Option<&Path> {
        let projects = self.file_path.parent()?;
        (projects.file_name()?.to_str()? == "projects")
            .then(|| projects.parent())
            .flatten()
    }

    pub fn check_project_path(&self, folder: &Path) -> Result<(), ProjectError> {
        if let Some(home) = self.data_home() {
            crate::global_bot::check_project_path(home, folder)?;
        }
        Ok(())
    }

    fn write_doc(&self, lock: &DirectoryLock, doc: &RegistryDocument) -> Result<(), ProjectError> {
        let mut body = serde_json::to_string_pretty(doc)
            .map_err(|e| ProjectError::new("SERIALIZE_ERROR", e.to_string()))?;
        body.push('\n');
        atomic_write_guarded(&self.file_path, body.as_bytes(), || Ok(lock.check_owned()?))
    }

    fn strict_doc(&self) -> Result<RegistryDocument, ProjectError> {
        Ok(RegistryDocument {
            projects: self.diagnostic_snapshot()?,
            ..RegistryDocument::empty()
        })
    }

    pub fn list(&self) -> Result<Vec<ProjectRegistryEntry>, ProjectError> {
        self.diagnostic_snapshot()
    }

    pub fn get(&self, workspace_id: &str) -> Result<Option<ProjectRegistryEntry>, ProjectError> {
        let entries = self.list()?;
        Ok(entries.into_iter().find(|e| e.workspace_id == workspace_id))
    }

    pub fn find_by_path(&self, folder: &str) -> Result<Option<ProjectRegistryEntry>, ProjectError> {
        let Some(norm) = normalize_path(folder) else {
            return Ok(None);
        };
        let real = resolve_real_path(&norm);
        let entries = self.list()?;
        Ok(entries
            .into_iter()
            .find(|e| e.path == norm || e.real_path == real))
    }

    /// Find existing registration by path/realPath or create a new UUIDv4 entry atomically.
    pub fn register(
        &self,
        folder: &str,
        remote_alias: Option<&str>,
    ) -> Result<ProjectRegistryEntry, ProjectError> {
        let lock = self.lock()?;
        self.register_locked(&lock, folder, remote_alias, None)
    }

    // Preallocated IDs distinguish the global bootstrap transaction (which owns the
    // protected global sandbox path) from managed bots (which still obey all path
    // and global-bot protections and must never collide with an existing workspace).
    pub(crate) fn register_locked(
        &self,
        lock: &DirectoryLock,
        folder: &str,
        remote_alias: Option<&str>,
        preallocated: Option<PreallocatedWorkspaceId<'_>>,
    ) -> Result<ProjectRegistryEntry, ProjectError> {
        lock.check_owned()?;
        let norm = normalize_path(folder).ok_or_else(|| ProjectError::code("INVALID_PATH"))?;
        let is_global = matches!(preallocated, Some(PreallocatedWorkspaceId::Global(_)));
        if !is_global {
            self.check_project_path(Path::new(&norm))?;
        }
        if let Some(PreallocatedWorkspaceId::Managed(id)) = preallocated
            && !is_uuid_v4(id)
        {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        if let Some(alias) = remote_alias
            && !is_valid_workspace_id(alias)
        {
            return Err(ProjectError::code("INVALID_ALIAS"));
        }
        let real = resolve_real_path(&norm);
        let mut doc = self.strict_doc()?;
        let mut dirty = false;
        if let Some(entry) = doc
            .projects
            .iter_mut()
            .find(|e| e.path == norm || e.real_path == real)
        {
            if !is_global
                && let Some(home) = self.data_home()
                && BotProfileStore::new(home)
                    .read_strict(&entry.workspace_id)?
                    .is_some_and(|profile| profile.is_global())
            {
                return Err(ProjectError::code(crate::BUILTIN_GLOBAL_BOT_PROTECTED));
            }
            match preallocated {
                Some(PreallocatedWorkspaceId::Global(id)) if id != entry.workspace_id => {
                    return Err(ProjectError::code("GLOBAL_BOT_IDENTITY_CONFLICT"));
                }
                Some(PreallocatedWorkspaceId::Managed(_)) => {
                    return Err(ProjectError::code("WORKSPACE_ID_CONFLICT"));
                }
                _ => {}
            }
            if entry.path != norm {
                if !entry.previous_paths.contains(&entry.path) {
                    entry.previous_paths.push(entry.path.clone());
                }
                entry.path = norm;
                entry.real_path = real;
                dirty = true;
            }
            if let Some(alias) = remote_alias
                && entry.remote_alias.as_deref() != Some(alias)
            {
                entry.remote_alias = Some(alias.to_owned());
                dirty = true;
            }
            let out = entry.clone();
            if dirty {
                self.write_doc(lock, &doc)?;
            }
            return Ok(out);
        }
        let (workspace_id, conflict_code) = match preallocated {
            Some(PreallocatedWorkspaceId::Global(id)) => {
                (id.to_owned(), "GLOBAL_BOT_IDENTITY_CONFLICT")
            }
            Some(PreallocatedWorkspaceId::Managed(id)) => (id.to_owned(), "WORKSPACE_ID_CONFLICT"),
            None => (uuid::Uuid::new_v4().to_string(), "WORKSPACE_ID_CONFLICT"),
        };
        if doc
            .projects
            .iter()
            .any(|entry| entry.workspace_id == workspace_id)
        {
            return Err(ProjectError::code(conflict_code));
        }
        let entry = ProjectRegistryEntry {
            workspace_id,
            path: norm,
            real_path: real,
            created_at: now_iso(),
            previous_paths: Vec::new(),
            remote_alias: remote_alias.map(str::to_owned),
        };
        doc.projects.push(entry.clone());
        self.write_doc(lock, &doc)?;
        Ok(entry)
    }

    pub fn update_path(
        &self,
        workspace_id: &str,
        new_folder: &str,
    ) -> Result<Option<ProjectRegistryEntry>, ProjectError> {
        let lock = self.lock()?;
        if let Some(home) = self.data_home()
            && BotProfileStore::new(home)
                .read_strict(workspace_id)?
                .is_some_and(|profile| profile.is_global())
        {
            return Err(ProjectError::code(crate::BUILTIN_GLOBAL_BOT_PROTECTED));
        }
        let norm = normalize_path(new_folder).ok_or_else(|| ProjectError::code("INVALID_PATH"))?;
        self.check_project_path(Path::new(&norm))?;
        let real = resolve_real_path(&norm);
        let mut doc = self.strict_doc()?;
        let mut dirty = false;
        if !doc.projects.iter().any(|e| e.workspace_id == workspace_id) {
            return Ok(None);
        }
        if doc.projects.iter().any(|other| {
            other.workspace_id != workspace_id
                && (other.path == norm
                    || other.real_path == real
                    || other.path == real
                    || other.real_path == norm)
        }) {
            return Err(ProjectError::code("PATH_TAKEN"));
        }
        let entry = doc
            .projects
            .iter_mut()
            .find(|e| e.workspace_id == workspace_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        if entry.path != norm || entry.real_path != real {
            entry.previous_paths.retain(|p| p != &norm);
            if entry.path != norm && !entry.previous_paths.contains(&entry.path) {
                entry.previous_paths.push(entry.path.clone());
            }
            entry.path = norm;
            entry.real_path = real;
            dirty = true;
        }
        let out = entry.clone();
        if dirty {
            self.write_doc(&lock, &doc)?;
        }
        Ok(Some(out))
    }

    pub fn is_protected_workspace(&self, workspace_id: &str) -> bool {
        if !is_valid_workspace_id(workspace_id) {
            return false;
        }
        if let Some(home) = self.data_home() {
            if BotProfileStore::new(home)
                .read_strict(workspace_id)
                .ok()
                .flatten()
                .is_some_and(|profile| profile.is_global())
            {
                return true;
            }
            let bootstrap_path = home.join("projects").join("global-bot-bootstrap.json");
            if let Ok(raw) = fs::read_to_string(&bootstrap_path)
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
                && val["workspaceId"].as_str() == Some(workspace_id)
            {
                return true;
            }
        }
        if let Ok(Some(entry)) = self.get(workspace_id)
            && self.check_project_path(Path::new(&entry.path)).is_err()
        {
            return true;
        }
        false
    }

    /// Reconcile a list of `(cached_id, path, added_at)` entries against `projects/registry.json`.
    /// Matches JS `createProjectRegistry().sync(workspaces)`: skips protected paths safely,
    /// preserves existing IDs by id or path/realPath, adopts valid unused UUIDv4 cache IDs,
    /// or allocates a fresh UUIDv4.
    pub fn sync_workspaces(
        &self,
        workspaces: &[(Option<&str>, Option<&str>, Option<&str>)],
    ) -> Result<Vec<Option<ProjectRegistryEntry>>, ProjectError> {
        if workspaces.is_empty() {
            return Ok(Vec::new());
        }
        let lock = self.lock()?;
        let mut doc = self.strict_doc()?;
        let mut dirty = false;
        let mut out = Vec::with_capacity(workspaces.len());

        for &(cached_id, raw_path, added_at) in workspaces {
            let trimmed_id = cached_id.map(str::trim).filter(|s| !s.is_empty());
            if let Some(id) = trimmed_id
                && is_uuid_v4(id)
                && let Some(existing) = doc.projects.iter().find(|e| e.workspace_id == id)
            {
                out.push(Some(existing.clone()));
                continue;
            }
            let Some(norm) = raw_path.and_then(normalize_path) else {
                out.push(None);
                continue;
            };
            if self.check_project_path(Path::new(&norm)).is_err() {
                out.push(None);
                continue;
            }
            let real = resolve_real_path(&norm);
            if let Some(existing) = doc.projects.iter().find(|e| {
                e.real_path == real || e.path == norm || e.real_path == norm || e.path == real
            }) {
                out.push(Some(existing.clone()));
                continue;
            }
            let workspace_id = match trimmed_id {
                Some(id)
                    if is_uuid_v4(id) && !doc.projects.iter().any(|e| e.workspace_id == id) =>
                {
                    id.to_owned()
                }
                _ => uuid::Uuid::new_v4().to_string(),
            };
            let created_at = added_at
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(now_iso);
            let entry = ProjectRegistryEntry {
                workspace_id,
                path: norm,
                real_path: real,
                created_at,
                previous_paths: Vec::new(),
                remote_alias: None,
            };
            doc.projects.push(entry.clone());
            dirty = true;
            out.push(Some(entry));
        }

        if dirty {
            self.write_doc(&lock, &doc)?;
        }
        Ok(out)
    }

    /// Set or clear `remote_alias` on an existing workspace entry.
    pub fn set_remote_alias(
        &self,
        workspace_id: &str,
        alias: Option<&str>,
    ) -> Result<Option<ProjectRegistryEntry>, ProjectError> {
        let cleaned = alias.map(str::trim).filter(|s| !s.is_empty());
        if let Some(a) = cleaned
            && !is_valid_workspace_id(a)
        {
            return Err(ProjectError::code("INVALID_ALIAS"));
        }
        let lock = self.lock()?;
        let mut doc = self.strict_doc()?;
        let Some(pos) = doc
            .projects
            .iter()
            .position(|e| e.workspace_id == workspace_id)
        else {
            return Ok(None);
        };
        if let Some(a) = cleaned
            && doc.projects.iter().any(|item| {
                item.workspace_id == a
                    || (item.remote_alias.as_deref() == Some(a)
                        && item.workspace_id != workspace_id)
            })
        {
            return Err(ProjectError::code("ALIAS_TAKEN"));
        }
        let mut dirty = false;
        let next_alias = cleaned.map(str::to_owned);
        if doc.projects[pos].remote_alias != next_alias {
            doc.projects[pos].remote_alias = next_alias;
            dirty = true;
        }
        let out = doc.projects[pos].clone();
        if dirty {
            self.write_doc(&lock, &doc)?;
        }
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn register_find_and_diagnostic_snapshot_preserve_contract() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("my-repo");
        fs::create_dir_all(&ws).unwrap();
        let reg = ProjectRegistry::new(dir.path());
        assert!(reg.diagnostic_snapshot().unwrap().is_empty());

        let first = reg
            .register(ws.to_str().unwrap(), Some("my-alias"))
            .unwrap();
        assert!(is_uuid_v4(&first.workspace_id));
        assert_eq!(first.remote_alias.as_deref(), Some("my-alias"));
        assert_eq!(
            reg.read_remote_aliases(&first.workspace_id),
            vec!["my-alias"]
        );

        // Re-registering same path returns identical workspaceId.
        let second = reg.register(&format!("{}/", ws.display()), None).unwrap();
        assert_eq!(first.workspace_id, second.workspace_id);

        // Corrupt file fails closed in diagnostic_snapshot without mutating disk.
        fs::write(reg.file_path(), "{broken").unwrap();
        assert_eq!(
            reg.diagnostic_snapshot().unwrap_err().code,
            "CORRUPT_REGISTRY"
        );
        assert_eq!(fs::read_to_string(reg.file_path()).unwrap(), "{broken");
    }

    #[test]
    fn update_path_preserves_id_tracks_previous_paths_and_rejects_collisions() {
        let dir = tempdir().unwrap();
        let ws_a = dir.path().join("repo-a");
        let ws_b = dir.path().join("repo-b");
        let ws_moved = dir.path().join("repo-a-moved");
        fs::create_dir_all(&ws_a).unwrap();
        fs::create_dir_all(&ws_b).unwrap();
        fs::create_dir_all(&ws_moved).unwrap();

        let reg = ProjectRegistry::new(dir.path());
        let entry_a = reg.register(ws_a.to_str().unwrap(), None).unwrap();
        let entry_b = reg.register(ws_b.to_str().unwrap(), None).unwrap();

        // Unknown workspace returns Ok(None).
        assert_eq!(
            reg.update_path(
                &uuid::Uuid::new_v4().to_string(),
                ws_moved.to_str().unwrap()
            )
            .unwrap(),
            None
        );

        // Collision with another workspace fails with PATH_TAKEN and keeps registry valid.
        let conflict = reg
            .update_path(&entry_a.workspace_id, ws_b.to_str().unwrap())
            .unwrap_err();
        assert_eq!(conflict.code, "PATH_TAKEN");
        assert_eq!(reg.diagnostic_snapshot().unwrap().len(), 2);
        assert_eq!(
            reg.get(&entry_a.workspace_id).unwrap().unwrap().path,
            entry_a.path
        );

        // Valid move keeps workspace_id, updates path/real_path, and records previous path.
        let moved = reg
            .update_path(&entry_a.workspace_id, &format!("{}/", ws_moved.display()))
            .unwrap()
            .unwrap();
        assert_eq!(moved.workspace_id, entry_a.workspace_id);
        assert_eq!(moved.path, ws_moved.to_string_lossy());
        assert_eq!(moved.real_path, resolve_real_path(&moved.path));
        assert_eq!(moved.previous_paths, vec![entry_a.path.clone()]);

        // Moving back deduplicates previous_paths cleanly.
        let moved_back = reg
            .update_path(&entry_a.workspace_id, ws_a.to_str().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(moved_back.path, entry_a.path);
        assert_eq!(moved_back.previous_paths, vec![moved.path]);
        assert_eq!(
            reg.get(&entry_b.workspace_id).unwrap().unwrap().path,
            entry_b.path
        );
    }

    #[test]
    fn register_locked_managed_enforces_path_global_and_id_protections() {
        let dir = tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let reg = ProjectRegistry::new(&home);
        let valid_id = uuid::Uuid::new_v4().to_string();

        // 1. Managed preallocated ID still enforces check_project_path (no global_id exemption).
        let global_sandbox = home.join("global-workspace");
        fs::create_dir_all(&global_sandbox).unwrap();
        {
            let lock = reg.lock().unwrap();
            let err = reg
                .register_locked(
                    &lock,
                    global_sandbox.to_str().unwrap(),
                    None,
                    Some(PreallocatedWorkspaceId::Managed(&valid_id)),
                )
                .unwrap_err();
            assert_eq!(err.code, "PROTECTED_PATH");
        }

        // 2. Managed preallocated ID rejects non-UUIDv4 identifiers.
        let ws_a = home.join("bots/bot-a");
        fs::create_dir_all(&ws_a).unwrap();
        {
            let lock = reg.lock().unwrap();
            let err = reg
                .register_locked(
                    &lock,
                    ws_a.to_str().unwrap(),
                    None,
                    Some(PreallocatedWorkspaceId::Managed("not-a-uuid")),
                )
                .unwrap_err();
            assert_eq!(err.code, "INVALID_WORKSPACE");
        }

        // 3. Managed preallocated ID writes exact workspace_id on fresh path and rejects ID/path conflicts.
        let registered = {
            let lock = reg.lock().unwrap();
            reg.register_locked(
                &lock,
                ws_a.to_str().unwrap(),
                None,
                Some(PreallocatedWorkspaceId::Managed(&valid_id)),
            )
            .unwrap()
        };
        assert_eq!(registered.workspace_id, valid_id);

        let ws_b = home.join("bots/bot-b");
        fs::create_dir_all(&ws_b).unwrap();
        {
            let lock = reg.lock().unwrap();
            let dup_id = reg
                .register_locked(
                    &lock,
                    ws_b.to_str().unwrap(),
                    None,
                    Some(PreallocatedWorkspaceId::Managed(&valid_id)),
                )
                .unwrap_err();
            assert_eq!(dup_id.code, "WORKSPACE_ID_CONFLICT");

            let another_id = uuid::Uuid::new_v4().to_string();
            let dup_path = reg
                .register_locked(
                    &lock,
                    ws_a.to_str().unwrap(),
                    None,
                    Some(PreallocatedWorkspaceId::Managed(&another_id)),
                )
                .unwrap_err();
            assert_eq!(dup_path.code, "WORKSPACE_ID_CONFLICT");
        }

        // 4. Managed preallocated ID enforces BUILTIN_GLOBAL_BOT_PROTECTED when path belongs to a global bot.
        let fake_global_ws = home.join("custom-global");
        fs::create_dir_all(&fake_global_ws).unwrap();
        let global_id = uuid::Uuid::new_v4().to_string();
        {
            let lock = reg.lock().unwrap();
            reg.register_locked(
                &lock,
                fake_global_ws.to_str().unwrap(),
                None,
                Some(PreallocatedWorkspaceId::Global(&global_id)),
            )
            .unwrap();
        }
        BotProfileStore::new(&home)
            .bootstrap_global(&crate::CreateBotProfile {
                workspace_id: &global_id,
                display_name: "Peer",
                managed: true,
                agent_conversation_id: "global-conv",
                avatar_salt: "",
            })
            .unwrap();
        {
            let lock = reg.lock().unwrap();
            let fresh_id = uuid::Uuid::new_v4().to_string();
            let err = reg
                .register_locked(
                    &lock,
                    fake_global_ws.to_str().unwrap(),
                    None,
                    Some(PreallocatedWorkspaceId::Managed(&fresh_id)),
                )
                .unwrap_err();
            assert_eq!(err.code, crate::BUILTIN_GLOBAL_BOT_PROTECTED);
        }
    }
}
