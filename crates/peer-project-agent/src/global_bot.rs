//! Durable identity of the built-in Bot. The registry lock owns bootstrap order,
//! and a journal keeps both IDs reserved until the conversation and policy exist.

use crate::{
    BotProfile, CreateBotProfile, NativeProjectHost, ProjectError, ProjectRegistryEntry,
    is_uuid_v4, now_iso,
};
use peer_protocol::LocalAccessLevel;
use peer_store::{NewProjectConversation, PolicyStore};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub const BUILTIN_GLOBAL_BOT_PROTECTED: &str = "BUILTIN_GLOBAL_BOT_PROTECTED";
const SANDBOX: &str = "global-workspace";
const BOOTSTRAP: &str = "global-bot-bootstrap.json";
const OWNER_MARKER: &str = ".peer-global-workspace";
const IDENTITY_CONFLICT: &str = "GLOBAL_BOT_IDENTITY_CONFLICT";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalBotBootstrap {
    pub workspace_id: String,
    pub profile: BotProfile,
    pub created: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Bootstrap {
    workspace_id: String,
    conversation_id: String,
    #[serde(default)]
    created: bool,
    #[serde(default)]
    complete: bool,
}

fn identity_conflict() -> ProjectError {
    ProjectError::code(IDENTITY_CONFLICT)
}

fn io_error(error: io::Error) -> ProjectError {
    ProjectError::new("IO_ERROR", error.to_string())
}

fn path_eq(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        if left == right {
            return true;
        }
        let left = left.to_string_lossy();
        let right = right.to_string_lossy();
        fn strip_prefix(path: &str) -> &str {
            path.strip_prefix(r"\\?\").unwrap_or(path)
        }
        strip_prefix(&left).eq_ignore_ascii_case(strip_prefix(&right))
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn within(path: &Path, root: &Path) -> bool {
    path.ancestors().any(|entry| path_eq(entry, root))
}

fn resolved_ancestor(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find_map(|entry| fs::canonicalize(entry).ok())
}

pub(crate) fn check_project_path(home: &Path, folder: &Path) -> Result<(), ProjectError> {
    let sandbox = home.join(SANDBOX);
    let anchor = fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let canonical = anchor.join(SANDBOX);
    let resolved_sandbox = fs::canonicalize(&sandbox).unwrap_or_else(|_| canonical.clone());
    if within(folder, &sandbox)
        || within(folder, &canonical)
        || resolved_ancestor(folder).is_some_and(|resolved| {
            within(&resolved, &canonical) || within(&resolved, &resolved_sandbox)
        })
    {
        return Err(ProjectError::code("PROTECTED_PATH"));
    }
    Ok(())
}

pub(crate) fn non_git_sandbox(home: &Path, root: &Path) -> bool {
    fs::canonicalize(home).is_ok_and(|home| path_eq(&home.join(SANDBOX), root))
        && fs::symlink_metadata(root.join(".git"))
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn directory_is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

fn check_sandbox(path: &Path) -> Result<(), ProjectError> {
    let metadata = fs::symlink_metadata(path).map_err(io_error)?;
    if directory_is_link(&metadata)
        || !metadata.is_dir()
        || !path_eq(&fs::canonicalize(path).map_err(io_error)?, path)
    {
        return Err(identity_conflict());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o7777 != 0o700 {
            return Err(identity_conflict());
        }
    }
    Ok(())
}

fn verify_owner(path: &Path, record: &Bootstrap) -> Result<(), ProjectError> {
    check_sandbox(path)?;
    let owner = path.join(OWNER_MARKER);
    let meta = fs::symlink_metadata(&owner).map_err(|_| identity_conflict())?;
    if !meta.is_file()
        || meta.len() != record.workspace_id.len() as u64
        || fs::read(&owner).map_err(|_| identity_conflict())? != record.workspace_id.as_bytes()
    {
        return Err(identity_conflict());
    }
    Ok(())
}

fn mark_owner(
    path: &Path,
    record: &Bootstrap,
    lock: &peer_store::DirectoryLock,
) -> Result<(), ProjectError> {
    let directory = peer_store::BoundDirectory::open(path).map_err(|_| identity_conflict())?;
    let owner = path.join(OWNER_MARKER);
    match fs::symlink_metadata(&owner) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            crate::atomic_write_guarded(&owner, record.workspace_id.as_bytes(), || {
                lock.check_owned()?;
                directory.check_current().map_err(|_| identity_conflict())
            })?;
        }
        _ => (),
    }
    directory.check_current().map_err(|_| identity_conflict())?;
    verify_owner(path, record)
}

fn prepare_sandbox(
    home: &Path,
    record: &Bootstrap,
    lock: &peer_store::DirectoryLock,
) -> Result<(), ProjectError> {
    let sandbox = home.join(SANDBOX);
    match fs::symlink_metadata(&sandbox) {
        Ok(_) if record.created || record.complete => return verify_owner(&sandbox, record),
        Ok(_) => {
            check_sandbox(&sandbox)?;
            return mark_owner(&sandbox, record, lock);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound && record.created => (),
        Err(error) => return Err(io_error(error)),
    }
    let parent = peer_store::BoundDirectory::open(home).map_err(|_| identity_conflict())?;
    let staged_name = format!(".global-workspace-{}", record.workspace_id);
    let staged = home.join(&staged_name);
    match fs::symlink_metadata(&staged) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            lock.check_owned()?;
            parent
                .create_child(&staged_name)
                .map_err(|_| identity_conflict())?;
        }
        Err(error) => return Err(io_error(error)),
        Ok(_) => check_sandbox(&staged)?,
    }
    mark_owner(&staged, record, lock)?;
    lock.check_owned()?;
    parent
        .publish_child(&staged_name, SANDBOX)
        .map_err(|_| identity_conflict())?;
    verify_owner(&sandbox, record)
}

fn entry_claims_sandbox(entry: &ProjectRegistryEntry, sandbox: &Path) -> bool {
    [&entry.path, &entry.real_path].into_iter().any(|path| {
        let path = Path::new(path);
        path_eq(path, sandbox) || fs::canonicalize(path).is_ok_and(|real| path_eq(&real, sandbox))
    })
}

fn check_entry(entry: &ProjectRegistryEntry, sandbox: &Path) -> Result<(), ProjectError> {
    let path = Path::new(&entry.path);
    if !path_eq(Path::new(&entry.real_path), sandbox)
        || !path_eq(&fs::canonicalize(path).map_err(io_error)?, sandbox)
        || directory_is_link(&fs::symlink_metadata(path).map_err(io_error)?)
    {
        return Err(identity_conflict());
    }
    Ok(())
}

fn journal_path(home: &Path) -> PathBuf {
    home.join("projects").join(BOOTSTRAP)
}

fn journal(home: &Path) -> Result<Option<Bootstrap>, ProjectError> {
    let path = journal_path(home);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(error)),
    };
    if !meta.is_file() || meta.len() > 4096 {
        return Err(identity_conflict());
    }
    let record: Bootstrap = serde_json::from_slice(&fs::read(path).map_err(io_error)?)
        .map_err(|_| identity_conflict())?;
    if !is_uuid_v4(&record.workspace_id) || record.conversation_id.is_empty() {
        return Err(identity_conflict());
    }
    Ok(Some(record))
}

pub(crate) fn bootstrap_incomplete(home: &Path, workspace: &str) -> bool {
    journal(home).map_or(true, |record| {
        record.is_some_and(|record| !record.complete && record.workspace_id == workspace)
    })
}

pub(crate) fn validate_published(
    home: &Path,
    workspace: &str,
    supplied_path: Option<&Path>,
) -> Result<(), ProjectError> {
    let record = journal(home)?
        .filter(|record| record.complete && record.workspace_id == workspace)
        .ok_or_else(|| ProjectError::code("GLOBAL_BOT_BOOTSTRAP_INCOMPLETE"))?;
    let sandbox = fs::canonicalize(home).map_err(io_error)?.join(SANDBOX);
    if let Some(path) = supplied_path
        && !fs::canonicalize(path).is_ok_and(|path| path_eq(&path, &sandbox))
    {
        return Err(identity_conflict());
    }
    verify_owner(&sandbox, &record)
}

impl NativeProjectHost {
    pub fn is_protected_global_bot(&self, workspace: &str) -> bool {
        self.profiles()
            .read(workspace)
            .is_some_and(|profile| profile.is_global())
            || bootstrap_incomplete(self.data_home(), workspace)
    }

    /// Bootstrap on explicit request. Registry publication and profile promotion
    /// share the same lock order as ordinary binding. Runtime leases are separate.
    pub fn ensure_global_bot(&self) -> Result<GlobalBotBootstrap, ProjectError> {
        let lock = self.registry().lock()?;
        let home = fs::canonicalize(self.data_home()).map_err(io_error)?;
        let sandbox = home.join(SANDBOX);
        let entries = self.registry().diagnostic_snapshot()?;
        let mut marked = None;
        for id in self.profiles().list_workspace_ids() {
            if let Some(profile) = self.profiles().read_strict(&id)?
                && profile.is_global()
            {
                if !profile.is_active() || profile.deletion_cleanup.is_some() || marked.is_some() {
                    return Err(identity_conflict());
                }
                marked = Some(profile);
            }
        }
        let mut matches = entries
            .iter()
            .filter(|entry| entry_claims_sandbox(entry, &sandbox));
        let matching = matches.next();
        if matches.next().is_some()
            || marked.as_ref().is_some_and(|profile| {
                matching.is_none_or(|entry| entry.workspace_id != profile.workspace_id)
            })
        {
            return Err(identity_conflict());
        }
        let had_entry = matching.is_some();
        if let Some(entry) = matching {
            check_sandbox(&sandbox)?;
            check_entry(entry, &sandbox)?;
        }
        let mut progress = journal(&home)?;
        if let Some(record) = &progress
            && matching.is_some_and(|entry| entry.workspace_id != record.workspace_id)
        {
            return Err(identity_conflict());
        }
        let existing = matching
            .map(|entry| self.profiles().read_strict(&entry.workspace_id))
            .transpose()?
            .flatten();
        if existing
            .as_ref()
            .is_some_and(|profile| !profile.is_active() || profile.deletion_cleanup.is_some())
        {
            return Err(ProjectError::code("ARCHIVED"));
        }

        let policies = PolicyStore::new(&home);
        if let Some(record) = progress.as_ref().filter(|record| record.complete) {
            let entry = matching.ok_or_else(identity_conflict)?;
            let profile = marked.as_ref().ok_or_else(identity_conflict)?;
            verify_owner(&sandbox, record)?;
            if profile.agent_conversation_id.as_deref() != Some(&record.conversation_id)
                || !self.verify_global_conversation(entry, &record.conversation_id)?
            {
                return Err(identity_conflict());
            }
            policies.read_existing(&entry.workspace_id)?;
            return Ok(GlobalBotBootstrap {
                workspace_id: entry.workspace_id.clone(),
                profile: self.bind_logical_bot(profile.clone())?,
                created: false,
            });
        }

        if progress.is_none() {
            if !had_entry {
                match fs::symlink_metadata(&sandbox) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(io_error(error)),
                    Ok(_) => return Err(identity_conflict()),
                }
            }
            let workspace_id = matching.map_or_else(
                || uuid::Uuid::new_v4().to_string(),
                |entry| entry.workspace_id.clone(),
            );
            let conversation_id = match existing
                .as_ref()
                .and_then(|profile| profile.agent_conversation_id.clone())
            {
                Some(id) => id,
                None if had_entry => {
                    let mut history = self
                        .conversations()
                        .list_all_metas_with_counts()?
                        .into_iter()
                        .filter(|meta| {
                            meta["workspaceId"] == workspace_id && meta["role"] == "project_agent"
                        });
                    let first = history.next();
                    if history.next().is_some() {
                        return Err(identity_conflict());
                    }
                    first
                        .and_then(|meta| meta["id"].as_str().map(str::to_owned))
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
                }
                None => uuid::Uuid::new_v4().to_string(),
            };
            let record = Bootstrap {
                workspace_id,
                conversation_id,
                created: !had_entry,
                complete: false,
            };
            lock.check_owned()?;
            let body = serde_json::to_vec(&record).map_err(|_| identity_conflict())?;
            crate::atomic_write_guarded(&journal_path(&home), &body, || Ok(lock.check_owned()?))?;
            progress = Some(record);
        }
        #[cfg(test)]
        tests::checkpoint("journal");
        let mut record = progress.ok_or_else(identity_conflict)?;
        lock.check_owned()?;
        prepare_sandbox(&home, &record, &lock)?;
        #[cfg(test)]
        tests::checkpoint("sandbox");
        let entry = match matching {
            Some(entry) => entry.clone(),
            None => self.registry().register_locked(
                &lock,
                sandbox.to_str().ok_or_else(identity_conflict)?,
                None,
                Some(crate::registry::PreallocatedWorkspaceId::Global(
                    &record.workspace_id,
                )),
            )?,
        };
        #[cfg(test)]
        tests::checkpoint("registry");
        let name = existing
            .as_ref()
            .map_or("Peer", |profile| &profile.display_name);
        if !self.verify_global_conversation(&entry, &record.conversation_id)? {
            lock.check_owned()?;
            self.conversations().create_project_conversation(
                &NewProjectConversation {
                    id: Some(&record.conversation_id),
                    title: name,
                    workspace_id: &entry.workspace_id,
                    workspace_path: Some(&entry.path),
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: &now_iso(),
                },
                None,
                None,
            )?;
        }
        lock.check_owned()?;
        policies.initialize(LocalAccessLevel::AskBeforeLocal, &now_iso(), None)?;
        #[cfg(test)]
        tests::checkpoint("conversation");
        let profile = self.profiles().bootstrap_global(&CreateBotProfile {
            workspace_id: &entry.workspace_id,
            display_name: name,
            managed: true,
            agent_conversation_id: &record.conversation_id,
            avatar_salt: "",
        })?;
        lock.check_owned()?;
        #[cfg(test)]
        tests::checkpoint("profile");
        policies.read_or_register(&entry.workspace_id, &now_iso())?;
        #[cfg(test)]
        tests::checkpoint("policy");
        verify_owner(&sandbox, &record)?;
        check_entry(&entry, &sandbox)?;
        if !self.verify_global_conversation(&entry, &record.conversation_id)? {
            return Err(identity_conflict());
        }
        lock.check_owned()?;
        let profile = self.bind_logical_bot(profile)?;
        record.complete = true;
        let body = serde_json::to_vec(&record).map_err(|_| identity_conflict())?;
        crate::atomic_write_guarded(&journal_path(&home), &body, || Ok(lock.check_owned()?))?;
        Ok(GlobalBotBootstrap {
            workspace_id: entry.workspace_id,
            profile,
            created: record.created,
        })
    }

    fn verify_global_conversation(
        &self,
        entry: &ProjectRegistryEntry,
        conversation_id: &str,
    ) -> Result<bool, ProjectError> {
        let snapshot = self.conversations().read_index_snapshot()?;
        let Some(metadata) = snapshot.metadata(conversation_id) else {
            return Ok(false);
        };
        if metadata["workspaceId"] != entry.workspace_id
            || metadata["role"] != "project_agent"
            || metadata["mode"] != "project_agent"
            || !metadata["parentConversationId"].is_null()
        {
            return Err(identity_conflict());
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FamiliarizeKind, MemoryStore, ProjectRegistry, WriteMemoryRequest};
    use std::{
        process::Command,
        sync::{Arc, Barrier},
    };

    pub(super) fn checkpoint(stage: &str) {
        if std::env::var("PEER_TEST_GLOBAL_BOOTSTRAP_CRASH").as_deref() == Ok(stage) {
            std::process::exit(86);
        }
    }

    #[test]
    fn global_bootstrap_recovers_after_each_durable_checkpoint() {
        for stage in [
            "journal",
            "sandbox",
            "registry",
            "conversation",
            "profile",
            "policy",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            let status = process(&home, "ensure")
                .env("PEER_TEST_GLOBAL_BOOTSTRAP_CRASH", stage)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(86), "{stage}");
            let pending = journal(&home).unwrap().unwrap();
            assert!(!pending.complete);
            let host = NativeProjectHost::new(&home, "test", None).unwrap();
            assert!(
                host.directory()
                    .list(&std::collections::HashMap::new())
                    .is_empty(),
                "{stage}"
            );
            let after = host.ensure_global_bot().unwrap();
            assert_eq!(after.workspace_id, pending.workspace_id, "{stage}");
            assert_eq!(
                after.profile.agent_conversation_id.as_deref(),
                Some(pending.conversation_id.as_str()),
                "{stage}"
            );
            assert_eq!(
                host.registry().diagnostic_snapshot().unwrap().len(),
                1,
                "{stage}"
            );
            assert!(journal(&home).unwrap().unwrap().complete, "{stage}");
            assert_eq!(
                host.conversations()
                    .list_all_metas_with_counts()
                    .unwrap()
                    .len(),
                1,
                "{stage}"
            );
        }
    }

    #[test]
    fn global_bootstrap_process_entry() {
        let Some(home) = std::env::var_os("PEER_TEST_GLOBAL_BOOTSTRAP_HOME") else {
            return;
        };
        let home = PathBuf::from(home);
        let job = std::env::var("PEER_TEST_GLOBAL_BOOTSTRAP_JOB").unwrap();
        if job == "dead_registry_owner" {
            let _lock = ProjectRegistry::new(&home).lock().unwrap();
            std::process::exit(0);
        }
        let host = NativeProjectHost::new(&home, "test", None).unwrap();
        host.ensure_global_bot().unwrap();
    }

    fn process(home: &Path, job: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "global_bot::tests::global_bootstrap_process_entry",
            ])
            .env("PEER_TEST_GLOBAL_BOOTSTRAP_HOME", home)
            .env("PEER_TEST_GLOBAL_BOOTSTRAP_JOB", job);
        command
    }

    #[test]
    fn global_bootstrap_serializes_processes_threads_and_recovers_dead_owner() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("data");
        let folder = dir.path().join("ordinary");
        fs::create_dir(&folder).unwrap();
        assert!(
            process(&home, "dead_registry_owner")
                .status()
                .unwrap()
                .success()
        );
        assert!(
            home.join("projects/registry.json.lock/owner.json")
                .is_file()
        );
        let mut child = process(&home, "ensure").spawn().unwrap();
        let barrier = Arc::new(Barrier::new(3));
        let observed = std::thread::scope(|scope| {
            let run = || {
                let host = NativeProjectHost::new(&home, "test", None).unwrap();
                barrier.wait();
                host.ensure_global_bot().unwrap()
            };
            let a = scope.spawn(run);
            let b = scope.spawn(run);
            let writer = scope.spawn(|| {
                barrier.wait();
                ProjectRegistry::new(&home)
                    .register(folder.to_str().unwrap(), None)
                    .unwrap()
            });
            assert!(is_uuid_v4(&writer.join().unwrap().workspace_id));
            let first = a.join().unwrap();
            let second = b.join().unwrap();
            assert_eq!(first.workspace_id, second.workspace_id);
            first
        });
        assert!(child.wait().unwrap().success());
        let entries = ProjectRegistry::new(&home).diagnostic_snapshot().unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|entry| is_uuid_v4(&entry.workspace_id)));
        assert!(!home.join("projects/registry.json.lock").exists());
        let host = NativeProjectHost::new(&home, "test", None).unwrap();
        let policy = PolicyStore::new(&home)
            .read_existing(&observed.workspace_id)
            .unwrap();
        assert_eq!(policy.access_level, LocalAccessLevel::AskBeforeLocal);
        let conversations = host.conversations().list_all_metas_with_counts().unwrap();
        assert_eq!(
            conversations
                .iter()
                .filter(|row| row["workspaceId"] == observed.workspace_id)
                .count(),
            1
        );
    }

    #[test]
    fn global_bootstrap_resumes_preallocated_ids_and_guards_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let host = NativeProjectHost::new(&home, "test", None).unwrap();
        let workspace = uuid::Uuid::new_v4().to_string();
        let conversation = uuid::Uuid::new_v4().to_string();
        let journal = Bootstrap {
            workspace_id: workspace.clone(),
            conversation_id: conversation.clone(),
            created: true,
            complete: false,
        };
        crate::atomic_write(&journal_path(&home), &serde_json::to_vec(&journal).unwrap()).unwrap();
        let first = host.ensure_global_bot().unwrap();
        assert!(first.created);
        assert_eq!(first.workspace_id, workspace);
        assert_eq!(
            first.profile.agent_conversation_id.as_deref(),
            Some(conversation.as_str())
        );
        assert_eq!(first.profile.familiarize.unwrap()["kind"], "skipped");
        assert_eq!(
            host.start_familiarize(&workspace, serde_json::json!({}))
                .unwrap()
                .kind,
            FamiliarizeKind::Skipped
        );
        assert!(
            host.directory()
                .read_interactions(&workspace, 8, None)
                .unwrap()
                .familiarize_offer
                .is_none()
        );

        let sandbox = home.join(SANDBOX);
        assert!(!sandbox.join(".git").exists());
        let child = sandbox.join("nested");
        fs::create_dir(&child).unwrap();
        for path in [&sandbox, &child] {
            assert_eq!(
                host.bind_workspace(path, None).unwrap_err().code,
                "PROTECTED_PATH"
            );
        }
        let profile_file = host.profiles().profile_file(&workspace);
        let profile_before = fs::read(&profile_file).unwrap();
        let registry_before = fs::read(host.registry().file_path()).unwrap();
        for response in [
            host.delete_bot_prepare(&workspace, true).unwrap(),
            host.delete_bot_finalize_cleanup(&workspace, true, None)
                .unwrap(),
        ] {
            assert_eq!(response["code"], BUILTIN_GLOBAL_BOT_PROTECTED);
        }
        assert_eq!(
            host.profiles().archive(&workspace).unwrap_err().code,
            BUILTIN_GLOBAL_BOT_PROTECTED
        );
        assert_eq!(
            host.registry()
                .update_path(&workspace, child.to_str().unwrap())
                .unwrap_err()
                .code,
            BUILTIN_GLOBAL_BOT_PROTECTED
        );
        assert_eq!(fs::read(&profile_file).unwrap(), profile_before);
        assert_eq!(
            fs::read(host.registry().file_path()).unwrap(),
            registry_before
        );
        assert!(child.is_dir());

        let mut profile = host.profiles().read(&workspace).unwrap();
        profile.kind = None;
        profile.display_name = "New Peer".into();
        profile
            .extra
            .insert("futureSetting".into(), serde_json::json!({"key":42}));
        assert!(host.profiles().save(profile).unwrap().is_global());
        let policies = PolicyStore::new(&home);
        let policy = policies.read_existing(&workspace).unwrap();
        policies
            .update_existing(
                &workspace,
                policy.revision,
                LocalAccessLevel::FullLocal,
                &now_iso(),
            )
            .unwrap();
        let second = host.ensure_global_bot().unwrap();
        assert!(!second.created);
        assert_eq!(second.profile.display_name, "New Peer");
        assert_eq!(second.profile.extra["futureSetting"]["key"], 42);
        assert_eq!(
            policies.read_existing(&workspace).unwrap().access_level,
            LocalAccessLevel::FullLocal
        );
        assert_eq!(
            crate::bot_memory_scope(&home, &workspace).unwrap(),
            peer_protocol::memory::MemoryScopeKey::global()
        );
        let store = MemoryStore::new(&home);
        let item = store
            .write(&WriteMemoryRequest {
                scope: "project",
                workspace_id: Some(&workspace),
                kind: "preference",
                text: "Preferred report title",
                trust: "stated",
                source_refs: vec!["my-input".into()],
                pinned: false,
                anchor_message_id: None,
                expires_at: None,
                topic_key: None,
                topic_value: None,
                file_anchors: None,
            })
            .unwrap();
        assert_eq!(item.scope, "user");
        let snapshot = crate::create_snapshot(&home, &workspace).unwrap();
        assert!(snapshot.item_ids.contains(&item.id));
        assert!(home.join("memory/snapshots.jsonl").is_file());
        assert!(store.user_file().is_file());
        assert!(!profile_file.parent().unwrap().join("memory").exists());
    }

    #[test]
    fn global_bootstrap_adopts_one_registered_workspace_without_resetting_identity() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let host = NativeProjectHost::new(&home, "test", None).unwrap();
        let sandbox = home.join(SANDBOX);
        peer_store::BoundDirectory::open(&home)
            .unwrap()
            .create_child(SANDBOX)
            .unwrap();
        let workspace_id = uuid::Uuid::new_v4().to_string();
        let entry = {
            let lock = host.registry().lock().unwrap();
            host.registry()
                .register_locked(
                    &lock,
                    sandbox.to_str().unwrap(),
                    None,
                    Some(crate::registry::PreallocatedWorkspaceId::Global(
                        &workspace_id,
                    )),
                )
                .unwrap()
        };
        let (existing, _) = host
            .ensure_registered_bot(&entry, false, Some("My Peer"))
            .unwrap();
        let mut renamed = existing.clone();
        renamed
            .extra
            .insert("future".to_owned(), serde_json::json!({"enabled":true}));
        host.profiles().save(renamed).unwrap();
        let policy = PolicyStore::new(&home);
        policy
            .initialize(LocalAccessLevel::AskBeforeLocal, &now_iso(), None)
            .unwrap();
        let before = policy.read_or_register(&workspace_id, &now_iso()).unwrap();
        policy
            .update_existing(
                &workspace_id,
                before.revision,
                LocalAccessLevel::SessionLocal,
                &now_iso(),
            )
            .unwrap();

        let adopted = host.ensure_global_bot().unwrap();
        assert!(!adopted.created);
        assert_eq!(adopted.workspace_id, workspace_id);
        assert_eq!(
            adopted.profile.agent_conversation_id,
            existing.agent_conversation_id
        );
        assert_eq!(adopted.profile.display_name, existing.display_name);
        assert_eq!(adopted.profile.avatar, existing.avatar);
        assert_eq!(adopted.profile.extra["future"]["enabled"], true);
        assert_eq!(
            policy.read_existing(&workspace_id).unwrap().access_level,
            LocalAccessLevel::SessionLocal
        );
        assert!(host.ensure_lease(&workspace_id).is_ok());
        assert!(host.holds_lease(&workspace_id));
        assert_eq!(
            host.delete_bot_prepare(&workspace_id, true).unwrap()["code"],
            BUILTIN_GLOBAL_BOT_PROTECTED
        );
        assert!(host.holds_lease(&workspace_id));
    }

    #[test]
    fn global_non_git_root_does_not_adopt_a_parent_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let host = NativeProjectHost::new(&home, "test", None).unwrap();
        let global = host.ensure_global_bot().unwrap();
        let sandbox = Path::new(
            &host
                .registry()
                .get(&global.workspace_id)
                .unwrap()
                .unwrap()
                .path,
        )
        .to_owned();
        // A parent marker must be irrelevant, even if ordinary discovery would fail on it.
        fs::write(home.join(".git"), "invalid parent metadata").unwrap();
        let adapter = crate::GoalWorktreeAdapter::new(&home, None);
        let binding = adapter.bind(
            "global-in-place",
            &sandbox,
            "report",
            "auto",
            None,
            crate::worktree::Baseline::Named(None),
        );
        assert_eq!(binding["effectiveIsolation"], "none");
        assert!(crate::worktree::verify_target(&home, &sandbox, &binding));
        let required = adapter.bind(
            "global-git",
            &sandbox,
            "report",
            "worktree",
            None,
            crate::worktree::Baseline::Named(None),
        );
        assert_eq!(
            required["isolationDiagnostic"]["reasonCode"],
            "git_not_repository"
        );
    }

    #[cfg(unix)]
    #[test]
    fn global_bootstrap_rejects_unrecorded_and_symlink_sandboxes() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("data");
        fs::create_dir(&home).unwrap();
        std::os::unix::fs::symlink(dir.path(), home.join(SANDBOX)).unwrap();
        let host = NativeProjectHost::new(&home, "test", None).unwrap();
        assert_eq!(
            host.ensure_global_bot().unwrap_err().code,
            IDENTITY_CONFLICT
        );
        assert!(host.registry().diagnostic_snapshot().unwrap().is_empty());
        assert!(
            fs::symlink_metadata(home.join(SANDBOX))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
}
