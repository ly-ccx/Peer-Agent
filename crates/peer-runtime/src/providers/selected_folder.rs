//! A virtual read target for one user-selected directory. Only the current
//! input's mounts are considered. A path in history never installs a mount.
use super::{HostError, Path, PathBuf, PreparedEffect, ProviderRegistry, RuntimeMode, Value};
use std::fs;

const PREFIX: &str = "__peer_folders__";
const DENIED: HostError = HostError("folder_reference_unavailable");

#[derive(Clone)]
pub struct SelectedFolder {
    root: PathBuf,
    key: String,
    identity: (u64, u64),
    created: Option<std::time::SystemTime>,
}

impl SelectedFolder {
    pub fn verify(
        home: &Path,
        root: PathBuf,
        identity: (u64, u64),
        created: Option<std::time::SystemTime>,
        key: &str,
    ) -> Result<Self, HostError> {
        let home = home.canonicalize().map_err(|_| DENIED)?;
        if root.parent().is_none()
            || !root.is_absolute()
            || root.starts_with(&home)
            || home.starts_with(&root)
            || !peer_policy::classify_path(&root).is_allowed()
            || key.len() != 64
            || !key.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(DENIED);
        }
        let selected = Self {
            root,
            identity,
            created,
            key: key.into(),
        };
        selected.validate()?;
        Ok(selected)
    }

    pub fn matches_digest(&self, key: &str) -> bool {
        self.key == key
    }

    pub fn label(&self) -> String {
        format!("{PREFIX}/{}", self.key)
    }

    pub(super) fn validate(&self) -> Result<(), HostError> {
        let meta = fs::symlink_metadata(&self.root).map_err(|_| DENIED)?;
        if !meta.is_dir()
            || meta.is_symlink()
            || self.created != meta.created().ok()
            || self.root.canonicalize().ok().as_ref() != Some(&self.root)
            || peer_store::path_dev_ino(&self.root).ok() != Some(self.identity)
        {
            return Err(DENIED);
        }
        Ok(())
    }

    fn relative(&self, path: &str) -> Result<String, HostError> {
        self.validate()?;
        let mut parts = path.split('/');
        if parts.next() != Some(PREFIX) || parts.next() != Some(&self.key) {
            return Err(DENIED);
        }
        let mut target = self.root.clone();
        for part in parts {
            if matches!(part, "" | "." | "..")
                || part.trim() != part
                || part.contains(['\\', ':'])
                || part.chars().any(char::is_control)
            {
                return Err(DENIED);
            }
            target.push(part);
            let meta = fs::symlink_metadata(&target).map_err(|_| DENIED)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.dev() != self.identity.0 || (meta.is_file() && meta.nlink() != 1) {
                    return Err(DENIED);
                }
            }
            if meta.is_symlink()
                || !(meta.is_file() || meta.is_dir())
                || !peer_policy::classify_path(&target).is_allowed()
                || target.canonicalize().ok().as_ref() != Some(&target)
            {
                return Err(DENIED);
            }
        }
        let rel = target.strip_prefix(&self.root).map_err(|_| DENIED)?;
        Ok(if rel.as_os_str().is_empty() {
            ".".into()
        } else {
            rel.to_str().ok_or(DENIED)?.into()
        })
    }

    // Reuse the real file provider and its admission port, scan budgets,
    // cancellation, privacy pruning and tool result machinery. Never supply
    // this directory to a process, write scope or general-purpose read root.
    pub fn prepare(
        &self,
        capability: &str,
        mut args: Value,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        let alias = match capability {
            "local.file.read" => "read_file",
            "local.file.list" => "list_files",
            "local.file.search" => "search_files",
            _ => return Err(DENIED),
        };
        let path = args["path"].as_str().ok_or(DENIED)?.to_owned();
        let rel = self.relative(&path)?;
        args["path"] = rel.into();
        let mut providers = ProviderRegistry::for_project_agent();
        let projection = providers
            .project_for_mode(RuntimeMode::ProjectAgent, Some(&[capability.to_owned()]))?;
        let mut effect = providers.prepare(&projection, alias, args, &self.root, home)?;
        let actual = effect.read_scope()?.ok_or(DENIED)?;
        if !actual.starts_with(&self.root) || !peer_policy::classify_path(actual).is_allowed() {
            return Err(DENIED);
        }
        effect.bind_folder(self.clone(), path)?;
        Ok(effect)
    }
}

impl ProviderRegistry {
    pub(crate) fn mount_folders(&mut self, selected: &[SelectedFolder]) {
        self.folders = selected.to_owned();
    }

    pub(super) fn selected_folder(
        &self,
        args: &Value,
    ) -> Result<Option<&SelectedFolder>, HostError> {
        let Some(path) = args["path"].as_str() else {
            return Ok(None);
        };
        let mut parts = path.split('/');
        if parts.next() != Some(PREFIX) {
            return Ok(None);
        }
        let key = parts.next().ok_or(DENIED)?;
        let folder = self
            .folders
            .iter()
            .find(|f| f.matches_digest(key))
            .ok_or(DENIED)?;
        folder.validate()?;
        Ok(Some(folder))
    }

    pub(crate) fn folder_contains(&self, args: &Value, path: &Path) -> bool {
        self.selected_folder(args).is_ok_and(|v| {
            v.is_some_and(|f| {
                path.starts_with(&f.root) && peer_policy::classify_path(path).is_allowed()
            })
        })
    }
}
