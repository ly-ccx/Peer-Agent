//! Local offline installer. No RPC payload can select files, identities or owners.
mod journal;
mod resources;
use crate::{
    BotProfile, BotProfileStore, ProjectError,
    runtime_binding::{direct_conversation_owned, matter_conversation_owned},
};
use peer_store::matter::v10::{
    self,
    cutover::{OfflineIsolation, Phase},
    importer::{self, Registration, SnapshotSource, SourceFile},
    legacy_archive::{ArchiveRecordKind as Kind, ArchiveScope},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, ProjectError>;
fn invalid(_: impl Sized) -> ProjectError {
    ProjectError::code("invalid_migration_source")
}
fn check(path: &Path) -> Result<()> {
    if path.canonicalize().map_err(invalid)? != path {
        return Err(invalid(()));
    }
    Ok(())
}
fn regular(path: &Path) -> Result<()> {
    check(path)?;
    if !path.is_file() {
        return Err(invalid(()));
    }
    Ok(())
}
fn blob(r: &Registration, path: PathBuf, kind: Kind, key: &str) -> Result<SourceFile> {
    regular(&path)?;
    let digest = crate::sha256_hex(&fs::read(&path).map_err(invalid)?);
    Ok(SourceFile {
        scope: r.scope.clone(),
        bound_to: Some(r.scope.clone()),
        kind,
        legacy_key: key.into(),
        ordinal_base: 0,
        physical_id: format!("{}:{key}", r.scope.bot_id),
        path,
        expected_digest: Some(digest),
        generation: 1,
        conversation: String::new(),
        parent: None,
        summary: String::new(),
    })
}
fn identity(home: &Path, profile: &BotProfile, root: &str) -> Result<(String, String)> {
    let path = home
        .join("project-runtime")
        .join(format!("registration-{}.json", profile.workspace_id));
    let uuid = || uuid::Uuid::new_v4().to_string();
    if !path.try_exists().map_err(invalid)? {
        let ids = (
            root,
            profile.registration_id.clone().unwrap_or_else(uuid),
            uuid(),
        );
        crate::atomic_write(&path, &serde_json::to_vec(&ids).map_err(invalid)?)?;
    }
    regular(&path)?;
    let (saved, bot, logical): (String, String, String) =
        serde_json::from_slice(&fs::read(path).map_err(invalid)?).map_err(invalid)?;
    if saved != root
        || profile.registration_id.as_ref().is_some_and(|b| b != &bot)
        || !uuid::Uuid::parse_str(&bot)
            .is_ok_and(|u| u.get_version_num() == 4 && u.to_string() == bot)
    {
        return Err(ProjectError::code("REGISTRATION_CONFLICT"));
    }
    Ok((bot, logical))
}

fn collect(
    home: &Path,
    profile: &BotProfile,
    index: &BTreeMap<String, Value>,
    src: &mut SnapshotSource,
) -> Result<()> {
    let w = &profile.workspace_id;
    let root = profile
        .agent_conversation_id
        .as_deref()
        .ok_or_else(|| invalid(()))?;
    let (bot, logical) = identity(home, profile, root)?;
    let mut r = Registration {
        scope: ArchiveScope {
            workspace_id: w.clone(),
            bot_id: bot,
        },
        logical_conversation_id: logical,
        legacy_scope: Some(w.clone()),
        chain: vec![],
        siblings: BTreeSet::new(),
        threads: BTreeMap::new(),
    };
    let mut next = Some(root);
    let mut uncertain = false;
    let mut seen = BTreeSet::new();
    while let Some(id) = next {
        if !seen.insert(id) {
            uncertain = true;
            break;
        }
        let Some(meta) = index
            .get(id)
            .filter(|m| direct_conversation_owned(profile, id, m))
        else {
            uncertain = true;
            break;
        };
        r.chain.push(id.into());
        next = meta["handoffDestinationId"].as_str();
        uncertain |= next.is_none() && !meta["handoffDestinationId"].is_null();
    }
    if r.chain.is_empty() {
        r.chain.push(root.to_owned());
    }
    for (id, meta) in index.iter().filter(|(_, m)| m["workspaceId"] == *w) {
        let (kind, parent) = if direct_conversation_owned(profile, id, meta) {
            match r.chain.iter().position(|c| c == id) {
                Some(0) => (Kind::Root, None),
                Some(i) => (Kind::H, Some(r.chain[i - 1].as_str())),
                None => {
                    r.siblings.insert(id.clone());
                    (Kind::Sibling, None)
                }
            }
        } else if matter_conversation_owned(profile, id, meta) {
            r.threads.insert(id.clone(), id.clone());
            (Kind::MatterThread, None)
        } else {
            (
                match meta["role"].as_str() {
                    Some("worker" | "work_session") => Kind::Worker,
                    Some("group_chat" | "group_speaker") => Kind::GroupChat,
                    _ => Kind::Detached,
                },
                None,
            )
        };
        let mut parts =
            importer::conversation_sources(home, &r, id, kind, parent, id).map_err(invalid)?;
        if parts.is_empty() && matches!(kind, Kind::Root | Kind::H | Kind::Sibling) {
            // Only a proven empty conversation may have no physical log.
            uncertain |= meta["messageCount"].as_u64() != Some(0);
            let empty = home
                .join("project-runtime")
                .join("empty-conversation.jsonl");
            if !empty.try_exists().map_err(invalid)? {
                crate::atomic_write(&empty, b"")?;
            }
            let mut entry = blob(&r, empty, kind, id)?;
            if entry.expected_digest.as_deref() != Some(crate::sha256_hex(b"").as_str()) {
                return Err(invalid(()));
            }
            entry.conversation = id.clone();
            entry.parent = parent.map(str::to_owned);
            parts.push(entry);
        }
        for part in &parts {
            regular(&part.path)?;
        }
        src.files.extend(parts);
    }
    let runtime = home.join("project-runtime").join(w);
    for (name, kind) in [
        ("input-cursor.json", Kind::Cursor),
        ("input-queue.jsonl", Kind::Queue),
    ] {
        let path = runtime.join(name);
        if path.try_exists().map_err(invalid)? {
            src.files.push(blob(&r, path, kind, name)?);
        }
    }
    let mut profile_entry = blob(
        &r,
        BotProfileStore::new(home).profile_file(w),
        Kind::Profile,
        "profile",
    )?;
    if uncertain {
        profile_entry.bound_to = None;
    }
    src.files.push(profile_entry);
    src.registrations.push(r);
    Ok(())
}

pub(crate) fn snapshot(offline: &OfflineIsolation) -> Result<SnapshotSource> {
    let home = offline.home();
    let profiles = BotProfileStore::new(home);
    let index = importer::conversation_index(home).map_err(invalid)?;
    let mut src = SnapshotSource {
        database: Some(offline.migration_database()),
        registrations: vec![],
        files: vec![],
    };
    let projects = home.join("projects");
    if !projects.try_exists().map_err(invalid)? {
        return Ok(src);
    }
    check(&projects)?;
    let mut ids = BTreeSet::new();
    for e in fs::read_dir(projects).map_err(invalid)? {
        let e = e.map_err(invalid)?;
        let id = e.file_name().into_string().map_err(invalid)?;
        if !crate::is_valid_workspace_id(&id) {
            continue;
        }
        if e.file_type().map_err(invalid)?.is_symlink() {
            return Err(invalid(()));
        }
        if e.file_type().map_err(invalid)?.is_dir() {
            ids.insert(id);
        }
    }
    for id in ids {
        if let Some(profile) = profiles.read_strict(&id)? {
            if profile.workspace_id != id {
                return Err(invalid(()));
            }
            collect(home, &profile, &index, &mut src)?;
        }
    }
    Ok(src)
}

pub fn migrate(offline: &OfflineIsolation) -> Result<()> {
    let src = build(offline)?;
    let kernel = offline.installed_kernel().map_err(invalid)?;
    let profiles = BotProfileStore::new(offline.home());
    for r in &src.registrations {
        profiles.bind_installed_registration(&r.scope.workspace_id, &kernel)?;
    }
    Ok(())
}

pub fn reimport(offline: &OfflineIsolation) -> Result<()> {
    offline
        .reimport_from_backup(|stage| build(stage).map(|_| ()).map_err(|_| v10::Error::Conflict))
        .map_err(|_| ProjectError::code("reimport_unverified_or_v10_changed"))
}

fn build(offline: &OfflineIsolation) -> Result<SnapshotSource> {
    let mut src = snapshot(offline)?;
    let _journal = journal::collect(offline, &mut src)?;
    let now = chrono::Utc::now().timestamp_millis();
    let proofs = resources::collect_resources(offline, &src)?;
    match offline.migrate_with_resources(&src, now, &proofs) {
        Ok(Phase::Installed) => (),
        Err(v10::Error::UnknownOutboxKind(_)) => {
            return Err(ProjectError::code("unknown_outbox_kind"));
        }
        _ => return Err(ProjectError::code("offline_cutover_failed")),
    }
    Ok(src)
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_store::{ConversationStore, NewProjectConversation, matter::MatterStore};
    #[test]
    fn profile_is_bound_only_after_verified_install() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        MatterStore::new(home).create_legacy_fixture().unwrap();
        let store = BotProfileStore::new(home);
        store
            .create(&crate::CreateBotProfile {
                workspace_id: "ws",
                display_name: "Offline",
                managed: false,
                agent_conversation_id: "root",
                avatar_salt: "",
            })
            .unwrap();
        let path = store.profile_file("ws");
        let mut json: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        json.as_object_mut().unwrap().remove("registrationId");
        let original = serde_json::to_vec(&json).unwrap();
        fs::write(&path, &original).unwrap();
        let conversations = ConversationStore::new(home);
        for (id, role, parent) in [
            ("root", "project_agent", None),
            ("m", "matter_thread", Some("root")),
        ] {
            conversations
                .create_project_conversation(
                    &NewProjectConversation {
                        id: Some(id),
                        title: "offline",
                        workspace_id: "ws",
                        workspace_path: None,
                        role,
                        parent_conversation_id: parent,
                        mode: "project_agent",
                        created_at: "2026-01-01T00:00:00.000Z",
                    },
                    None,
                    None,
                )
                .unwrap();
            fs::write(home.join("conversations").join(format!("{id}.jsonl")),format!("{{\"id\":\"{id}-message\",\"createdAt\":\"2026-01-01T00:00:00.000Z\",\"kind\":\"user_input\"}}\n")).unwrap();
        }
        let offline = OfflineIsolation::acquire(home, true, true, true).unwrap();
        let src = snapshot(&offline).unwrap();
        let r = &src.registrations[0];
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(
            r.logical_conversation_id,
            snapshot(&offline).unwrap().registrations[0].logical_conversation_id
        );
        migrate(&offline).unwrap();
        let profile = store.read_strict("ws").unwrap().unwrap();
        assert_eq!(profile.registration_id.as_ref(), Some(&r.scope.bot_id));
        drop(offline);
        let k = v10::MatterKernelV10::open_live(home).unwrap();
        assert_eq!(
            k.logical_for_bot("ws", &r.scope.bot_id).unwrap(),
            Some(r.logical_conversation_id.clone())
        );
        assert_eq!(
            k.workspace_writer_state("ws").unwrap().unwrap().mode,
            v10::WorkspaceMode::Active
        );
        let page = k
            .read_logical_timeline_page("ws", &r.logical_conversation_id, None, 10)
            .unwrap();
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0]["payload"]["message"]["id"], "root-message");
        let a = v10::legacy_archive::open_read_only(&home.join("project-runtime/legacy_archive"))
            .unwrap();
        assert_eq!(
            a.read_legacy_matter_thread(&r.scope, "m", None, None, 1)
                .unwrap()
                .messages[0]["id"],
            "m-message"
        );
    }
}
