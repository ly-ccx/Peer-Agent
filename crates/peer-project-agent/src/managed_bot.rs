use crate::{
    BotAvatar, BotProfileStore, NativeProjectHost, ProjectError, ProjectRegistry,
    clean_display_name, now_iso,
};
use peer_protocol::LocalAccessLevel;
use peer_store::{BoundDirectory, DirectoryLock, PolicyStore};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

pub(crate) struct BotCreation {
    target: PathBuf,
    parent: BoundDirectory,
    missing: Vec<String>,
    requested: PathBuf,
    pub(crate) name: String,
    pub(crate) avatar: Option<BotAvatar>,
    managed: bool,
    proposed_avatar: bool,
}

fn error(code: &'static str) -> ProjectError {
    ProjectError::code(code)
}

fn home_dir() -> Result<PathBuf, ProjectError> {
    #[allow(deprecated)]
    std::env::home_dir().ok_or_else(|| error("INVALID_PATH"))
}

fn must_be_abs(path: &Path) -> Result<(), ProjectError> {
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().len() > 4096 {
        return Err(error("INVALID_PATH"));
    }
    Ok(())
}

fn open_directory(path: &Path) -> Result<BoundDirectory, ProjectError> {
    BoundDirectory::open(path).map_err(|_| error("INVALID_PATH"))
}

fn check_path(home: &Path, target: &Path, root: Option<&Path>) -> Result<(), ProjectError> {
    crate::global_bot::check_project_path(home, target)?;
    let user_home = fs::canonicalize(home_dir()?).map_err(|_| error("INVALID_PATH"))?;
    let data_home = fs::canonicalize(home).map_err(|_| error("INVALID_PATH"))?;
    if target.parent().is_none()
        || target == user_home
        || target == data_home
        || root.is_some_and(|root| root.parent().is_none() || root == data_home)
    {
        return Err(error("PROTECTED_PATH"));
    }
    Ok(())
}

fn missing(path: &Path) -> Result<bool, ProjectError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(_) => Err(error("INVALID_PATH")),
    }
}

fn directory_anchor(path: &Path) -> Result<(BoundDirectory, Vec<String>), ProjectError> {
    let mut known = path;
    let mut suffix = Vec::new();
    loop {
        match fs::canonicalize(known) {
            Ok(canonical) => {
                suffix.reverse();
                return Ok((open_directory(&canonical)?, suffix));
            }
            Err(_) if missing(known)? => {
                let name = known
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| error("INVALID_PATH"))?;
                suffix.push(name.to_owned());
                known = known.parent().ok_or_else(|| error("INVALID_PATH"))?;
            }
            Err(_) => return Err(error("INVALID_PATH")),
        }
    }
}

fn managed_name(raw: &str) -> Result<String, ProjectError> {
    let stripped: String = raw
        .chars()
        .filter(|ch| {
            !ch.is_control()
                && !"/\\<>:\"|?*".contains(*ch)
                && !matches!(ch, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}')
        })
        .collect();
    let name: String = stripped
        .trim()
        .trim_end_matches(['.', ' '])
        .trim()
        .chars()
        .take(40)
        .collect();
    let name = name.trim_end_matches(['.', ' ']).to_owned();
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let reserved = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    if name.is_empty() || reserved {
        return Err(error("INVALID_NAME"));
    }
    Ok(name)
}

fn display_name(raw: Option<&str>, default: &str) -> Result<String, ProjectError> {
    let name = clean_display_name(raw.unwrap_or(default));
    if name.is_empty() {
        return Err(error("INVALID_NAME"));
    }
    Ok(name)
}

impl BotCreation {
    pub(crate) fn bind(
        home: &Path,
        folder: &Path,
        name: Option<&str>,
        avatar: Option<BotAvatar>,
    ) -> Result<Self, ProjectError> {
        must_be_abs(folder)?;
        crate::global_bot::check_project_path(home, folder)?;
        let target = fs::canonicalize(folder).map_err(|_| error("INVALID_PATH"))?;
        check_path(home, &target, None)?;
        let parent = open_directory(&target)?;
        let name = display_name(
            name,
            target
                .file_name()
                .and_then(|part| part.to_str())
                .unwrap_or("Project"),
        )?;
        Ok(Self {
            target,
            parent,
            missing: Vec::new(),
            requested: folder.to_path_buf(),
            name,
            avatar,
            managed: false,
            proposed_avatar: false,
        })
    }

    pub(crate) fn managed(
        home: &Path,
        configured: Option<&Path>,
        name: Option<&str>,
        avatar: Option<BotAvatar>,
    ) -> Result<Self, ProjectError> {
        let root = match configured {
            Some(path) => path.to_path_buf(),
            None => home_dir()?.join("Peer"),
        };
        must_be_abs(&root)?;
        if root
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(error("INVALID_PATH"));
        }
        let (parent, missing_root) = directory_anchor(&root)?;
        let canonical_root = parent.path().join(missing_root.iter().collect::<PathBuf>());
        crate::global_bot::check_project_path(home, &canonical_root)?;
        let base = managed_name(name.unwrap_or("Project"))?;
        for attempt in 1..=99 {
            let candidate = if attempt == 1 {
                base.clone()
            } else {
                let suffix = format!("-{attempt}");
                let stem: String = base.chars().take(40 - suffix.len()).collect();
                format!("{}{suffix}", stem.trim_end_matches(['.', ' ']))
            };
            let target = canonical_root.join(&candidate);
            check_path(home, &target, Some(&canonical_root))?;
            if missing(&target)?
                && ProjectRegistry::new(home)
                    .find_by_path(target.to_str().ok_or_else(|| error("INVALID_PATH"))?)?
                    .is_none()
            {
                let mut suffix = missing_root.clone();
                suffix.push(candidate.clone());
                return Ok(Self {
                    target,
                    parent,
                    missing: suffix,
                    requested: root,
                    name: candidate,
                    avatar,
                    managed: true,
                    proposed_avatar: false,
                });
            }
        }
        Err(error("NAME_EXHAUSTED"))
    }

    pub(crate) fn with_proposed_avatar(mut self, home: &Path) -> Result<Self, ProjectError> {
        if self.avatar.is_none() {
            self.avatar = Some(BotProfileStore::new(home).propose_project_avatar()?);
            self.proposed_avatar = true;
        }
        Ok(self)
    }

    pub(crate) fn uses_managed_root(&self) -> bool {
        self.managed
    }

    pub(crate) fn check_managed_root(&self, configured: Option<&Path>) -> Result<(), ProjectError> {
        let root = match configured {
            Some(root) => root.to_path_buf(),
            None => home_dir()?.join("Peer"),
        };
        if root != self.requested {
            return Err(error("PATH_CHANGED"));
        }
        Ok(())
    }

    pub(crate) fn claim_path(&self) -> &Path {
        self.parent.path()
    }

    pub(crate) fn preview(&self) -> Value {
        json!({
            "kind": "project_bot_creation",
            "mode": if self.managed { "managed" } else { "bind" },
            "path": self.target,
            "displayName": self.name,
            "avatar": self.avatar,
            "localAccessLevel": "ask_before_local"
        })
    }

    pub(crate) fn conflict(&self, home: &Path) -> Result<Option<Value>, ProjectError> {
        let entries = ProjectRegistry::new(home).diagnostic_snapshot()?;
        for entry in entries {
            let claims_target = [&entry.path, &entry.real_path].into_iter().any(|path| {
                Path::new(path) == self.target
                    || fs::canonicalize(path).is_ok_and(|path| path == self.target)
            });
            if !claims_target {
                continue;
            }
            let Some(profile) = BotProfileStore::new(home).read_strict(&entry.workspace_id)? else {
                continue;
            };
            return Ok(Some(match profile {
                profile if profile.is_global() => json!({"ok":false,"code":"PROTECTED_PATH"}),
                profile if profile.is_active() && profile.deletion_cleanup.is_none() => {
                    json!({"ok":false,"code":"ALREADY_BOUND","workspaceId":entry.workspace_id,"displayName":profile.display_name})
                }
                _ => json!({"ok":false,"code":"ARCHIVED"}),
            }));
        }
        Ok(None)
    }

    pub(crate) fn commit(
        self,
        host: &NativeProjectHost,
        lock: &DirectoryLock,
    ) -> Result<Value, ProjectError> {
        lock.check_owned()?;
        self.parent
            .check_current()
            .map_err(|_| error("PATH_CHANGED"))?;
        if let Some(conflict) = self.conflict(host.data_home())? {
            return Ok(conflict);
        }
        check_path(host.data_home(), &self.target, None)?;
        if self.proposed_avatar
            && self
                .avatar
                .as_ref()
                .is_none_or(|avatar| !host.profiles().proposed_avatar_available(avatar))
        {
            return Err(error("PROPOSAL_CHANGED"));
        }
        let directory = if self.managed {
            let (current, missing_root) = directory_anchor(&self.requested)?;
            if current.path() != self.parent.path()
                || missing_root.as_slice() != &self.missing[..self.missing.len() - 1]
            {
                return Err(error("PATH_CHANGED"));
            }
            if !missing(&self.target)? {
                return Err(error("PATH_CHANGED"));
            }
            self.missing
                .iter()
                .try_fold(self.parent.clone(), |directory, name| {
                    lock.check_owned()
                        .map_err(|_| error("execution_outcome_unknown"))?;
                    directory
                        .create_child(name)
                        .map_err(|_| error("execution_outcome_unknown"))
                })?
        } else {
            if fs::canonicalize(&self.requested).map_err(|_| error("PATH_CHANGED"))? != self.target
            {
                return Err(error("PATH_CHANGED"));
            }
            self.parent.clone()
        };
        if directory.path() != self.target || directory.check_current().is_err() {
            return Err(error(if self.managed {
                "execution_outcome_unknown"
            } else {
                "PATH_CHANGED"
            }));
        }
        let target = self.target.to_str().ok_or_else(|| error("INVALID_PATH"))?;
        let publish = || -> Result<Value, ProjectError> {
            let entry = host.registry().register_locked(lock, target, None, None)?;
            let policies = PolicyStore::new(host.data_home());
            policies.initialize(LocalAccessLevel::AskBeforeLocal, &now_iso(), None)?;
            let (mut profile, _) =
                host.ensure_registered_bot(&entry, self.managed, Some(&self.name))?;
            if let Some(avatar) = self.avatar {
                profile.avatar = avatar;
                profile.avatar_salt = None;
                profile = host.profiles().save(profile)?;
            }
            policies.read_or_register(&entry.workspace_id, &now_iso())?;
            directory
                .check_current()
                .map_err(|_| error("PATH_CHANGED"))?;
            Ok(
                json!({"ok":true,"workspaceId":entry.workspace_id,"displayName":profile.display_name,"path":entry.path,"profile":profile}),
            )
        };
        publish().map_err(|cause| ProjectError::new("execution_outcome_unknown", cause.to_string()))
    }
}

impl NativeProjectHost {
    /// Standard managed folder allocator for Desktop and approved native tools.
    pub fn create_managed_bot(
        &self,
        root: Option<&Path>,
        name: &str,
    ) -> Result<Value, ProjectError> {
        let lock = self.registry().lock()?;
        BotCreation::managed(self.data_home(), root, Some(name), None)?.commit(self, &lock)
    }
}
