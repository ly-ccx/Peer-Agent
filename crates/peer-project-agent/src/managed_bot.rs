use crate::{
    BotAvatar, BotProfileStore, NativeProjectHost, ProjectError, ProjectRegistry,
    clean_display_name, is_uuid_v4, now_iso, registry::PreallocatedWorkspaceId,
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
    preallocated_workspace_id: Option<String>,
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
            preallocated_workspace_id: None,
        })
    }

    pub(crate) fn managed(
        home: &Path,
        configured: Option<&Path>,
        name: Option<&str>,
        avatar: Option<BotAvatar>,
    ) -> Result<Self, ProjectError> {
        Self::managed_with_ids(home, configured, name, avatar, || {
            uuid::Uuid::new_v4().to_string()
        })
    }

    fn managed_with_ids(
        home: &Path,
        configured: Option<&Path>,
        name: Option<&str>,
        avatar: Option<BotAvatar>,
        mut next_id: impl FnMut() -> String,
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
        let display_name = display_name(name, "Project")?;
        let registry = ProjectRegistry::new(home);
        for _ in 0..64 {
            let workspace_id = next_id().to_ascii_lowercase();
            if !is_uuid_v4(&workspace_id) {
                return Err(error("INVALID_WORKSPACE"));
            }
            let folder_name = format!("bot-{}", &workspace_id[..8]);
            let target = canonical_root.join(&folder_name);
            check_path(home, &target, Some(&canonical_root))?;
            let target_str = target.to_str().ok_or_else(|| error("INVALID_PATH"))?;
            if missing(&target)?
                && registry.find_by_path(target_str)?.is_none()
                && registry.get(&workspace_id)?.is_none()
            {
                let mut suffix = missing_root.clone();
                suffix.push(folder_name);
                return Ok(Self {
                    target,
                    parent,
                    missing: suffix,
                    requested: root,
                    name: display_name,
                    avatar,
                    managed: true,
                    proposed_avatar: false,
                    preallocated_workspace_id: Some(workspace_id),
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
        if let Some(id) = self.preallocated_workspace_id.as_deref()
            && host.registry().get(id)?.is_some()
        {
            return Err(error("WORKSPACE_ID_CONFLICT"));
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
        let preallocated = self
            .preallocated_workspace_id
            .as_deref()
            .map(PreallocatedWorkspaceId::Managed);
        let publish = || -> Result<Value, ProjectError> {
            let entry = host
                .registry()
                .register_locked(lock, target, None, preallocated)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CreateBotProfile;
    use tempfile::tempdir;

    #[test]
    fn managed_bot_uses_short_workspace_id_folder_and_preserves_duplicate_display_names() {
        let dir = tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap().join(".peer-agent");
        fs::create_dir_all(&home).unwrap();
        let managed_root = dir.path().canonicalize().unwrap().join("managed");
        let host = NativeProjectHost::new(&home, "test", None).unwrap();

        let first = host
            .create_managed_bot(Some(&managed_root), "Reports")
            .unwrap();
        let second = host
            .create_managed_bot(Some(&managed_root), "Reports")
            .unwrap();

        assert_eq!(first["ok"], true, "{first}");
        assert_eq!(second["ok"], true, "{second}");
        assert_eq!(first["displayName"], "Reports");
        assert_eq!(first["profile"]["displayName"], "Reports");
        assert_eq!(first["profile"]["managed"], true);
        assert_eq!(second["displayName"], "Reports");
        assert_eq!(second["profile"]["displayName"], "Reports");
        assert_eq!(second["profile"]["managed"], true);

        let id1 = first["workspaceId"].as_str().unwrap();
        let id2 = second["workspaceId"].as_str().unwrap();
        assert!(is_uuid_v4(id1));
        assert!(is_uuid_v4(id2));
        assert_ne!(id1, id2);

        let path1 = PathBuf::from(first["path"].as_str().unwrap());
        let path2 = PathBuf::from(second["path"].as_str().unwrap());
        assert_eq!(path1, managed_root.join(format!("bot-{}", &id1[..8])));
        assert_eq!(path2, managed_root.join(format!("bot-{}", &id2[..8])));
        assert_ne!(path1, path2);
        assert!(path1.is_dir());
        assert!(path2.is_dir());

        let reg1 = host.registry().get(id1).unwrap().unwrap();
        let reg2 = host.registry().get(id2).unwrap().unwrap();
        assert_eq!(PathBuf::from(reg1.path), path1);
        assert_eq!(PathBuf::from(reg2.path), path2);
    }

    #[test]
    fn managed_bot_allows_special_and_reserved_names_with_safe_ascii_folder() {
        let dir = tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap().join(".peer-agent");
        fs::create_dir_all(&home).unwrap();
        let managed_root = dir.path().canonicalize().unwrap().join("managed");
        let host = NativeProjectHost::new(&home, "test", None).unwrap();

        let cases = [
            ("UI/UX: 客服? <v2>*", "UI/UX: 客服? <v2>*"),
            ("CON", "CON"),
            ("aux", "aux"),
            ("a\\b.", "a\\b."),
            ("..", ".."),
            ("  笔记. ", "笔记."),
            ("\x07\u{200b}hello\u{202e}/world", "hello/world"),
        ];
        for (raw, expected_display) in cases {
            let created = host.create_managed_bot(Some(&managed_root), raw).unwrap();
            assert_eq!(created["ok"], true, "{raw}: {created}");
            assert_eq!(created["displayName"], expected_display);
            assert_eq!(created["profile"]["displayName"], expected_display);
            let workspace_id = created["workspaceId"].as_str().unwrap();
            assert!(is_uuid_v4(workspace_id));
            let folder_path = PathBuf::from(created["path"].as_str().unwrap());
            let folder_name = folder_path.file_name().unwrap().to_str().unwrap();
            assert_eq!(folder_name, format!("bot-{}", &workspace_id[..8]));
            assert!(
                folder_name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            );
            assert!(folder_path.is_dir());
        }

        let long_raw = format!("\x01{}", "甲".repeat(45));
        let long_created = host
            .create_managed_bot(Some(&managed_root), &long_raw)
            .unwrap();
        assert_eq!(long_created["displayName"], "甲".repeat(40));

        for invalid in [
            "",
            "   ",
            "\x00\x1f\x7f",
            " \u{200b}\u{200f}\u{202a}\u{202e} ",
        ] {
            let err = host
                .create_managed_bot(Some(&managed_root), invalid)
                .unwrap_err();
            assert_eq!(err.code, "INVALID_NAME", "{invalid:?}");
        }
    }

    #[test]
    fn managed_bot_rename_and_legacy_managed_folder_keep_existing_paths() {
        let dir = tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap().join(".peer-agent");
        fs::create_dir_all(&home).unwrap();
        let managed_root = dir.path().canonicalize().unwrap().join("managed");
        let host = NativeProjectHost::new(&home, "test", None).unwrap();

        let created = host
            .create_managed_bot(Some(&managed_root), "Initial Name")
            .unwrap();
        let workspace_id = created["workspaceId"].as_str().unwrap();
        let original_path = created["path"].as_str().unwrap().to_owned();

        let mut profile = host.profiles().read(workspace_id).unwrap();
        profile.display_name = "Renamed / Bot.".to_owned();
        let renamed = host.profiles().save(profile).unwrap();
        assert_eq!(renamed.display_name, "Renamed / Bot.");
        assert_eq!(
            host.registry().get(workspace_id).unwrap().unwrap().path,
            original_path
        );
        assert!(Path::new(&original_path).is_dir());

        // Legacy managed folder (pre-existing path named after old bot displayName) stays readable & renamable.
        let legacy_path = managed_root.join("Wendy Marvell");
        fs::create_dir_all(&legacy_path).unwrap();
        let legacy_entry = host
            .registry()
            .register(legacy_path.to_str().unwrap(), None)
            .unwrap();
        let (legacy_profile, created_flag) = host
            .profiles()
            .create(&CreateBotProfile {
                workspace_id: &legacy_entry.workspace_id,
                display_name: "Wendy Marvell",
                managed: true,
                agent_conversation_id: "legacy-conv",
                avatar_salt: "",
            })
            .unwrap();
        assert!(created_flag);
        assert_eq!(legacy_profile.display_name, "Wendy Marvell");
        assert!(legacy_profile.managed);

        let mut updated_legacy = host.profiles().read(&legacy_entry.workspace_id).unwrap();
        updated_legacy.display_name = "Wendy / Sky".to_owned();
        let saved_legacy = host.profiles().save(updated_legacy).unwrap();
        assert_eq!(saved_legacy.display_name, "Wendy / Sky");
        assert_eq!(
            host.registry()
                .get(&legacy_entry.workspace_id)
                .unwrap()
                .unwrap()
                .path,
            legacy_path.to_string_lossy()
        );
        assert!(legacy_path.is_dir());
    }

    #[test]
    fn managed_bot_retries_collisions_exhausts_after_64_and_rejects_commit_id_conflict() {
        let dir = tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap().join(".peer-agent");
        fs::create_dir_all(&home).unwrap();
        let managed_root = dir.path().canonicalize().unwrap().join("managed");
        fs::create_dir_all(&managed_root).unwrap();
        let host = NativeProjectHost::new(&home, "test", None).unwrap();

        let taken_id = "11111111-1111-4111-8111-111111111111";
        let free_id = "22222222-2222-4222-8222-222222222222";
        fs::create_dir_all(managed_root.join("bot-11111111")).unwrap();

        let mut seq = vec![taken_id.to_owned(), free_id.to_owned()].into_iter();
        let creation = BotCreation::managed_with_ids(
            &home,
            Some(&managed_root),
            Some("Preview Bot"),
            None,
            || seq.next().unwrap(),
        )
        .unwrap();
        let preview = creation.preview();
        assert_eq!(preview["displayName"], "Preview Bot");
        assert_eq!(
            preview["path"],
            managed_root.join("bot-22222222").to_string_lossy().as_ref()
        );

        let exhausted = BotCreation::managed_with_ids(
            &home,
            Some(&managed_root),
            Some("Exhausted"),
            None,
            || taken_id.to_owned(),
        )
        .err()
        .unwrap();
        assert_eq!(exhausted.code, "NAME_EXHAUSTED");

        // If the preallocated workspaceId is registered before commit, commit fails without creating the folder.
        let other_dir = dir.path().canonicalize().unwrap().join("other");
        fs::create_dir_all(&other_dir).unwrap();
        {
            let lock = host.registry().lock().unwrap();
            host.registry()
                .register_locked(
                    &lock,
                    other_dir.to_str().unwrap(),
                    None,
                    Some(PreallocatedWorkspaceId::Managed(free_id)),
                )
                .unwrap();
        }
        let lock = host.registry().lock().unwrap();
        let err = creation.commit(&host, &lock).unwrap_err();
        assert_eq!(err.code, "WORKSPACE_ID_CONFLICT");
        assert!(!managed_root.join("bot-22222222").exists());
    }
}
