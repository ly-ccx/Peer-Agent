//! A local folder selection attests a directory identity, never a tree of
//! uploaded bytes. Only its opaque digest and display label enter an input.
use super::{ProjectError, is_valid_sha256_hex, sanitize_attachment_label};
use crate::{BotProfileStore, is_valid_workspace_id};
use peer_runtime::providers::SelectedFolder;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const UNAVAILABLE: &str = "FOLDER_REFERENCE_UNAVAILABLE";
const MIME: &str = "inode/directory";
const MAX_RECORD: u64 = 32 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    nonce: String,
    workspace: String,
    conversation: String,
    registration: Option<String>,
    attachment: String,
    name: String,
    root: PathBuf,
    identity: (u64, u64),
    created: Option<std::time::SystemTime>,
}

fn owner(home: &Path, ws: &str) -> Result<(String, Option<String>), &'static str> {
    if !is_valid_workspace_id(ws) {
        return Err(UNAVAILABLE);
    }
    let profile = BotProfileStore::new(home)
        .read(ws)
        .filter(|p| p.is_active() && p.workspace_id == ws)
        .ok_or(UNAVAILABLE)?;
    Ok((
        profile
            .agent_conversation_id
            .filter(|id| !id.is_empty())
            .ok_or(UNAVAILABLE)?,
        profile.registration_id,
    ))
}

fn storage(home: &Path, ws: &str, create: bool) -> Result<PathBuf, &'static str> {
    let mut dir = home.canonicalize().map_err(|_| UNAVAILABLE)?;
    for name in ["project-runtime", ws, "attachment-folders"] {
        dir.push(name);
        if create && !dir.exists() {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            if let Err(e) = builder.create(&dir)
                && e.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err("ATTACHMENT_WRITE_FAILED");
            }
        }
        if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && !m.is_symlink())
            || dir.canonicalize().ok().as_ref() != Some(&dir)
        {
            return Err(UNAVAILABLE);
        }
    }
    Ok(dir)
}

fn metadata(id: &str, name: &str, key: &str) -> Value {
    json!({"id":id,"name":name,"mimeType":MIME,"size":0,"kind":"folder","sourceKind":"user_upload","blobDigest":key})
}

/// Called only by the explicit local picker/drop RPC, never by submit or
/// recovery. Neither enumeration nor a read of any child is needed here.
pub fn select(home: &Path, ws: &str, path: &Path, id: &str) -> Result<Value, &'static str> {
    let (conversation, registration) = owner(home, ws)?;
    let valid = |s: &str| !s.is_empty() && s == s.trim() && !s.chars().any(char::is_control);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("INVALID_ATTACHMENT")?;
    if !valid(id)
        || id.chars().count() > 80
        || !valid(name)
        || name.chars().count() > 240
        || !path.is_absolute()
        || !peer_policy::classify_path(path).is_allowed()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        || !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.is_symlink())
    {
        return Err("PATH_DENIED");
    }
    // Bind the object the user picked. A symlink in a parent must not
    // silently turn a displayed directory into some other selection.
    let identity = peer_store::path_dev_ino(path).map_err(|_| "PATH_DENIED")?;
    let root = path.canonicalize().map_err(|_| "NOT_FOUND")?;
    #[cfg(unix)]
    {
        // macOS exposes /var and /tmp as aliases into /private.
        #[cfg(target_os = "macos")]
        let literal = ["/var", "/tmp"]
            .iter()
            .find_map(|alias| {
                path.strip_prefix(alias)
                    .ok()
                    .map(|rest| Path::new("/private").join(&alias[1..]).join(rest))
            })
            .unwrap_or_else(|| path.to_owned());
        #[cfg(not(target_os = "macos"))]
        let literal = path;
        if root != literal || peer_store::open_readonly_nofollow(&root).is_err() {
            return Err("PATH_DENIED");
        }
    }
    #[cfg(windows)]
    for ancestor in path.ancestors() {
        peer_store::path_dev_ino(ancestor).map_err(|_| "PATH_DENIED")?;
    }
    let record = Record {
        nonce: uuid::Uuid::new_v4().to_string(),
        workspace: ws.into(),
        conversation,
        registration,
        attachment: id.into(),
        name: name.into(),
        identity,
        created: fs::metadata(&root).ok().and_then(|m| m.created().ok()),
        root,
    };
    let bytes = serde_json::to_vec(&record).map_err(|_| UNAVAILABLE)?;
    if bytes.len() as u64 > MAX_RECORD {
        return Err(UNAVAILABLE);
    }
    let key = format!("{:x}", Sha256::digest(&bytes));
    SelectedFolder::verify(home, record.root, identity, record.created, &key)
        .map_err(|_| "PATH_DENIED")?;
    let dir = storage(home, ws, true)?;
    crate::atomic_write_guarded(&dir.join(format!("{key}.json")), &bytes, || {
        if storage(home, ws, false).ok().as_ref() != Some(&dir) {
            return Err(ProjectError::code(UNAVAILABLE));
        }
        Ok(())
    })
    .map_err(|_| "ATTACHMENT_WRITE_FAILED")?;
    Ok(metadata(id, name, &key))
}

pub(super) fn normalize(item: &Value) -> Result<Value, ProjectError> {
    let err = || ProjectError::code("INVALID_ATTACHMENT");
    let name = item["name"].as_str().ok_or_else(err)?;
    let id = item["id"].as_str().ok_or_else(err)?;
    let key = item["blobDigest"]
        .as_str()
        .filter(|s| is_valid_sha256_hex(s))
        .ok_or_else(err)?;
    if item["kind"] != "folder"
        || item["mimeType"] != MIME
        || item
            .get("size")
            .or_else(|| item.get("sizeBytes"))
            .and_then(Value::as_u64)
            != Some(0)
        || name.is_empty()
        || name.chars().count() > 240
        || id.is_empty()
        || id.chars().count() > 80
        || name.trim() != name
        || id.trim() != id
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
        || [
            "localPath",
            "sourcePath",
            "filePath",
            "text",
            "dataUrl",
            "url",
            "path",
        ]
        .iter()
        .any(|k| item.get(k).is_some())
    {
        return Err(err());
    }
    Ok(metadata(id, name, key))
}

pub fn resolve(home: &Path, ws: &str, item: &Value) -> Result<SelectedFolder, ProjectError> {
    let unavailable = || ProjectError::code(UNAVAILABLE);
    let att = normalize(item)?;
    let (conversation, registration) = owner(home, ws).map_err(|_| unavailable())?;
    let key = att["blobDigest"].as_str().ok_or_else(unavailable)?;
    let dir = storage(home, ws, false).map_err(|_| unavailable())?;
    let mut bytes = Vec::new();
    let file = peer_store::open_readonly_nofollow(&dir.join(format!("{key}.json")))
        .map_err(|_| unavailable())?;
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= MAX_RECORD)
    {
        return Err(unavailable());
    }
    file.take(MAX_RECORD + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unavailable())?;
    if format!("{:x}", Sha256::digest(&bytes)) != key
        || storage(home, ws, false).ok().as_ref() != Some(&dir)
    {
        return Err(unavailable());
    }
    let r: Record = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
    if r.workspace != ws
        || r.conversation != conversation
        || r.registration != registration
        || r.attachment != att["id"]
        || r.name != att["name"]
    {
        return Err(unavailable());
    }
    SelectedFolder::verify(home, r.root, r.identity, r.created, key).map_err(|_| unavailable())
}

pub(crate) fn mounts<'a>(
    home: &Path,
    ws: &str,
    items: impl Iterator<Item = &'a Value>,
) -> Result<Vec<SelectedFolder>, ProjectError> {
    items
        .filter(|a| a["kind"] == "folder")
        .map(|a| resolve(home, ws, a))
        .collect()
}

pub(crate) fn for_turn(
    home: &Path,
    ws: &str,
    inputs: &[crate::ProjectInput],
) -> Result<Vec<SelectedFolder>, ProjectError> {
    let entries = || inputs.iter().flat_map(|i| i.attachments.iter().flatten());
    if !entries().any(|a| a["kind"] == "folder") {
        return Ok(Vec::new());
    }
    if inputs.iter().any(|input| {
        input.surface != "desktop" || input.workspace_id != ws || !input.thread_target.is_main()
    }) {
        return Err(ProjectError::code("FOLDER_MAIN_CHAT_ONLY"));
    }
    mounts(home, ws, entries())
}

pub(super) fn hint(item: &Value, folder: &SelectedFolder, external: bool) -> String {
    let name = sanitize_attachment_label(item["name"].as_str(), "folder");
    let tools = if external {
        "the available Peer workspace commands (managed CLI: workspace list, workspace read, workspace search; MCP: workspace_list, workspace_read, workspace_search)"
    } else {
        "list_files, read_file, search_files"
    };
    format!(
        "[Attached read-only folder {name}]\nVirtual path {} (use {tools} with this prefix for each relative path).",
        folder.label()
    )
}
