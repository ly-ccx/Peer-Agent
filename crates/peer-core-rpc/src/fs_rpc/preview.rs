pub(super) mod workspace_link;
use crate::{
    fs_rpc::{
        DEFAULT_MAX_IMAGE_FILE_BYTES, DEFAULT_MAX_TEXT_FILE_BYTES, PACKAGED_DOCUMENT_EXTENSIONS,
        clean_git_command, image_mime_from_path, inside_path, is_binary_buffer, normalize_lexical,
        path_to_slash_string, sha256_prefixed,
    },
    server::ServerContext,
    settings_rpc::read_settings,
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use peer_project_agent::ProjectRegistry;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

const MAX_PREVIEW_ENTRIES_PER_SENDER: usize = 128;
const CHALLENGE_TTL: Duration = Duration::from_secs(5 * 60);

const PRIVATE_DIRS: &[&str] = &[
    ".peer-agent",
    ".git",
    ".ssh",
    ".gnupg",
    ".aws",
    ".kube",
    ".azure",
    ".docker",
    "keychain",
    "keychains",
    "keyrings",
    "credentials",
    "credential-store",
    "secrets",
    "serviceaccounts",
];

const RUNTIME_DIRS: &[&str] = &[
    "auth",
    "browser-artifacts",
    "cache",
    "conversations",
    "credential-vault",
    "goal-plans",
    "mcp",
    "models",
    "project-runtime",
    "projects",
    "secrets",
    "shell-artifacts",
    "sqlite",
    "storage",
];

fn is_private_file_name(name_lower: &str) -> bool {
    let trimmed = name_lower.trim_end_matches([' ', '.']);
    if matches!(
        trimmed,
        ".netrc"
            | "_netrc"
            | ".npmrc"
            | ".pypirc"
            | ".git-credentials"
            | ".env"
            | "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
            | "id_dsa"
            | "shadow"
            | "master.passwd"
    ) {
        return true;
    }
    if trimmed.starts_with(".env.") && trimmed.len() > 5 {
        return true;
    }
    matches!(
        Path::new(trimmed)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or(""),
        "key" | "pem" | "p12" | "pfx" | "keychain" | "keychain-db"
    )
}

/// Exact port of `createDocumentPathPolicy` from `document-preview-path.mjs`.
pub(crate) fn is_protected_path(target: &Path, data_home: &Path, task_root: Option<&Path>) -> bool {
    let target_str = target.to_string_lossy();
    let target_lower = target_str.to_ascii_lowercase();
    let normalized_target = normalize_lexical(target);
    let physical_data_home = fs::canonicalize(data_home).ok();

    let runtime_root = [Some(data_home), physical_data_home.as_deref()]
        .into_iter()
        .flatten()
        .find(|root| inside_path(root, &normalized_target));

    let task_local = if let (Some(troot), Some(rroot)) = (task_root, runtime_root) {
        let wt_dir = rroot.join("goal-plans").join("worktrees");
        troot != wt_dir && inside_path(&wt_dir, troot) && inside_path(troot, &normalized_target)
    } else {
        false
    };

    if let Some(rroot) = runtime_root
        && !task_local
        && let Ok(rel) = normalized_target.strip_prefix(rroot)
    {
        let comps: Vec<String> = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
                _ => None,
            })
            .collect();
        if comps.len() <= 1
            || comps.first().is_some_and(|first| {
                RUNTIME_DIRS.contains(&first.as_str()) || first.starts_with('.')
            })
        {
            return true;
        }
    }

    let checked_parts: Vec<String> = if task_local {
        task_root
            .and_then(|tr| normalized_target.strip_prefix(tr).ok())
            .map(|rel| {
                rel.to_string_lossy()
                    .to_ascii_lowercase()
                    .split(['/', '\\'])
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    } else {
        target_lower
            .split(['/', '\\'])
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };

    if checked_parts.iter().any(|part| {
        let trimmed = part.trim_end_matches([' ', '.']);
        PRIVATE_DIRS.contains(&trimmed) || is_private_file_name(trimmed)
    }) {
        return true;
    }

    let all_parts: Vec<&str> = target_lower
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    let joined = all_parts.join("/");
    for forbidden in [
        ".config/gh",
        ".config/gcloud",
        ".config/op",
        "appdata/local/1password",
        "appdata/local/bitwarden",
        "appdata/roaming/1password",
        "appdata/roaming/bitwarden",
    ] {
        if joined == forbidden
            || joined.starts_with(&format!("{forbidden}/"))
            || joined.ends_with(&format!("/{forbidden}"))
            || joined.contains(&format!("/{forbidden}/"))
        {
            return true;
        }
    }

    let slash_lower = target_lower.replace('\\', "/");
    for sys_prefix in [
        "/etc/ssh",
        "/etc/ssl",
        "/etc/sudoers",
        "/private/etc/ssh",
        "/private/etc/ssl",
        "/private/etc/sudoers",
        "/proc",
        "/sys",
        "/dev",
    ] {
        if slash_lower == sys_prefix || slash_lower.starts_with(&format!("{sys_prefix}/")) {
            return true;
        }
    }

    false
}

pub(crate) fn is_valid_sha256_digest(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn is_valid_git_commit_oid(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn is_git_document_revision(value: Option<&Value>) -> bool {
    let Some(obj) = value.and_then(Value::as_object) else {
        return false;
    };
    if obj.get("kind").and_then(Value::as_str) != Some("git") {
        return false;
    }
    let Some(commit) = obj.get("commit").and_then(Value::as_str) else {
        return false;
    };
    if !is_valid_git_commit_oid(commit) {
        return false;
    }
    match obj.get("repositoryId") {
        None | Some(Value::Null) => true,
        Some(Value::String(repo_id)) => is_valid_sha256_digest(repo_id),
        _ => false,
    }
}

pub(crate) fn valid_expected_observation(value: Option<&Value>) -> bool {
    let Some(val) = value else {
        return true;
    };
    if val.is_null() {
        return true;
    }
    let Some(obj) = val.as_object() else {
        return false;
    };
    let Some(resource_id) = obj.get("resourceId").and_then(Value::as_str) else {
        return false;
    };
    if !is_valid_sha256_digest(resource_id) {
        return false;
    }
    match obj.get("contentVersion") {
        None | Some(Value::Null) => true,
        Some(Value::String(ver)) => is_valid_sha256_digest(ver),
        _ => false,
    }
}

pub(crate) fn document_identity(reference: &Value, root: &Path, target: &Path) -> Value {
    let workspace_id = reference["workspaceId"].as_str().unwrap_or("");
    let root_str = root.to_string_lossy().to_string();
    let session_id = reference
        .get("task")
        .and_then(|t| t.get("sessionId"))
        .and_then(Value::as_str);
    let plan_id = reference
        .get("task")
        .and_then(|t| t.get("planId"))
        .and_then(Value::as_str);

    let source_payload = serde_json::to_string(&json!([
        "peer-document-source-v1",
        workspace_id,
        root_str,
        session_id,
        plan_id,
    ]))
    .unwrap_or_default();
    let source_id = sha256_prefixed(source_payload.as_bytes());

    let rel = target
        .strip_prefix(root)
        .map(path_to_slash_string)
        .unwrap_or_else(|_| path_to_slash_string(target));
    let resource_payload =
        serde_json::to_string(&json!(["peer-document-v1", source_id, rel])).unwrap_or_default();
    let resource_id = sha256_prefixed(resource_payload.as_bytes());

    json!({
        "sourceId": source_id,
        "relativePath": rel,
        "resourceId": resource_id,
    })
}

pub(crate) struct ObservationCheck {
    pub(crate) ok: bool,
    pub(crate) status: &'static str,
    pub(crate) identity: Value,
    pub(crate) observation: Value,
}

pub(crate) fn observe_document_read(
    reference: &Value,
    root: &Path,
    target: &Path,
    bytes: &[u8],
) -> ObservationCheck {
    let identity = document_identity(reference, root, target);
    let content_version = sha256_prefixed(bytes);
    let mut observation = identity.clone();
    observation["contentVersion"] = json!(content_version);

    let expected = reference
        .get("expectedObservation")
        .filter(|v| !v.is_null());
    let status = if !valid_expected_observation(expected) {
        "invalid_path"
    } else if let Some(exp) = expected {
        if exp.get("resourceId").and_then(Value::as_str) != identity["resourceId"].as_str() {
            "source_changed"
        } else if let Some(exp_ver) = exp.get("contentVersion").and_then(Value::as_str) {
            if exp_ver != content_version {
                "version_changed"
            } else {
                "ok"
            }
        } else {
            "ok"
        }
    } else {
        "ok"
    };

    ObservationCheck {
        ok: status == "ok",
        status,
        identity,
        observation,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedDocument {
    pub(crate) target: PathBuf,
    pub(crate) root: PathBuf,
    pub(crate) git_directory: Option<PathBuf>,
    pub(crate) preview_source: Option<String>,
    pub(crate) expected_file_id: Option<(u64, u64)>,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolveDocFailure {
    pub(crate) status: String,
    pub(crate) error: Option<String>,
    pub(crate) attempted_root: Option<String>,
    pub(crate) candidates: Option<Vec<Value>>,
}

impl ResolveDocFailure {
    fn status(s: &str) -> Self {
        Self {
            status: s.to_owned(),
            error: Some(s.to_owned()),
            attempted_root: None,
            candidates: None,
        }
    }

    fn with_error(status: &str, err: &str) -> Self {
        Self {
            status: status.to_owned(),
            error: Some(err.to_owned()),
            attempted_root: None,
            candidates: None,
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut out = json!({
            "ok": false,
            "status": self.status,
            "content": "",
            "error": self.error.as_deref().unwrap_or(&self.status),
        });
        if let Some(root) = &self.attempted_root {
            out["attemptedRoot"] = json!(root);
        }
        if let Some(cands) = &self.candidates {
            out["candidates"] = json!(cands);
        }
        out
    }
}

fn has_control_chars(s: &str) -> bool {
    s.chars().any(|c| (c as u32) <= 0x1f)
}

fn is_valid_id_token(s: &str) -> bool {
    !s.trim().is_empty()
        && s.len() <= 256
        && !s
            .chars()
            .any(|c| (c as u32) <= 0x1f || matches!(c, '/' | '\\' | ':'))
}

fn is_knowledge_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("peer-knowledge")
}

fn is_peer_knowledge_remote(remote: &str) -> bool {
    let trimmed = remote.trim().to_ascii_lowercase();
    let stripped = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("git@github.com:"))
        .or_else(|| trimmed.strip_prefix("ssh://git@github.com/"))
        .unwrap_or("");
    let stripped = stripped.trim_end_matches('/');
    stripped == "ly-ccx/peer-knowledge" || stripped == "ly-ccx/peer-knowledge.git"
}

fn read_git_origin(root: &Path) -> Option<String> {
    let top_out = clean_git_command(root)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !top_out.status.success() {
        return None;
    }
    let top = String::from_utf8_lossy(&top_out.stdout).trim().to_owned();
    let canonical_top = fs::canonicalize(&top).ok()?;
    let canonical_root = fs::canonicalize(root).ok()?;
    if canonical_top != canonical_root {
        return None;
    }
    let remote_out = clean_git_command(root)
        .args(["config", "--local", "--get", "remote.origin.url"])
        .output()
        .ok()?;
    if !remote_out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&remote_out.stdout)
            .trim()
            .to_owned(),
    )
}

fn most_specific_root(roots: &[PathBuf], target: &Path, ceiling: Option<&Path>) -> Option<PathBuf> {
    let mut best: Option<PathBuf> = ceiling.map(Path::to_path_buf);
    for root in roots {
        let len_better = best
            .as_ref()
            .is_none_or(|b| root.as_os_str().len() > b.as_os_str().len());
        let under_ceiling = ceiling.is_none_or(|c| inside_path(c, root));
        if len_better && under_ceiling && inside_path(root, target) {
            best = Some(root.clone());
        }
    }
    best
}

fn knowledge_configuration(
    root: &Path,
    data_home: &Path,
) -> Option<Result<PathBuf, ResolveDocFailure>> {
    if let Ok(configured) = std::env::var("PEER_KNOWLEDGE_ROOT")
        && !configured.trim().is_empty()
    {
        return Some(Ok(PathBuf::from(configured)));
    }
    let config_path = root.join(".peer-workspace.local.json");
    match fs::symlink_metadata(&config_path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Some(Err(ResolveDocFailure::status("permission_denied")));
        }
        Err(_) => return Some(Err(ResolveDocFailure::status("invalid_path"))),
    }
    let physical_config = match fs::canonicalize(&config_path) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Some(Err(ResolveDocFailure::status("permission_denied")));
        }
        Err(_) => return Some(Err(ResolveDocFailure::status("invalid_path"))),
    };
    if !inside_path(root, &physical_config) || is_protected_path(&physical_config, data_home, None)
    {
        return Some(Err(ResolveDocFailure::status("permission_denied")));
    }
    let text = match fs::read_to_string(&physical_config) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Some(Err(ResolveDocFailure::status("permission_denied")));
        }
        Err(_) => return Some(Err(ResolveDocFailure::status("invalid_path"))),
    };
    let parsed: Value = match serde_json::from_str::<Value>(&text) {
        Ok(v) if v.is_object() => v,
        _ => return Some(Err(ResolveDocFailure::status("invalid_path"))),
    };
    let hint_val = parsed.get("peerKnowledgeRoot")?;
    if hint_val.is_null() {
        return None;
    }
    let Some(hint) = hint_val.as_str() else {
        return Some(Err(ResolveDocFailure::status("invalid_path")));
    };
    if hint.is_empty() {
        return None;
    }
    if hint.trim().is_empty() || has_control_chars(hint) {
        return Some(Err(ResolveDocFailure::status("invalid_path")));
    }
    let resolved = if Path::new(hint).is_absolute() {
        PathBuf::from(hint)
    } else {
        normalize_lexical(&root.join(hint))
    };
    Some(Ok(resolved))
}

fn find_knowledge_root(
    root: &Path,
    registered: &[PathBuf],
    data_home: &Path,
    optional: bool,
    external: bool,
    configuration: Option<&Result<PathBuf, ResolveDocFailure>>,
) -> Result<Option<PathBuf>, ResolveDocFailure> {
    if let Some(Err(err)) = configuration {
        return Err(err.clone());
    }
    let mut groups: Vec<(Vec<PathBuf>, bool)> = Vec::new();
    if let Some(Ok(cfg_root)) = configuration {
        groups.push((vec![cfg_root.clone()], false));
    } else {
        if !external {
            groups.push((
                vec![root.join("Peer-Knowledge"), root.join("peer-knowledge")],
                true,
            ));
        }
        if let Some(parent) = root.parent() {
            groups.push((
                vec![parent.join("Peer-Knowledge"), parent.join("peer-knowledge")],
                false,
            ));
        }
        let reg_matches: Vec<PathBuf> = registered
            .iter()
            .filter(|c| {
                c.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(is_knowledge_name)
            })
            .cloned()
            .collect();
        groups.push((reg_matches, false));
    }

    for (candidates, within_ws) in groups {
        let mut matched: HashSet<PathBuf> = HashSet::new();
        for cand in candidates {
            match fs::canonicalize(&cand) {
                Ok(canonical) => {
                    if within_ws && (canonical == root || !inside_path(root, &canonical)) {
                        continue;
                    }
                    if is_protected_path(&canonical, data_home, None) {
                        continue;
                    }
                    if canonical.is_dir()
                        && read_git_origin(&canonical)
                            .as_deref()
                            .is_some_and(is_peer_knowledge_remote)
                    {
                        matched.insert(canonical);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    return Err(ResolveDocFailure::status("permission_denied"));
                }
                Err(_) => {}
            }
        }
        if matched.len() > 1 {
            return Err(ResolveDocFailure::status("ambiguous_path"));
        }
        if let Some(only) = matched.into_iter().next() {
            return Ok(Some(only));
        }
    }

    if optional && configuration.is_none() {
        Ok(None)
    } else {
        Err(ResolveDocFailure::status("workspace_unavailable"))
    }
}

fn checked_historical_document_path(
    target: &Path,
    scope: &Path,
    data_home: &Path,
    task_root: Option<&Path>,
) -> Result<ResolvedDocument, ResolveDocFailure> {
    if !inside_path(scope, target) {
        return Err(ResolveDocFailure::status("scope_denied"));
    }
    let mut ancestor = target.to_path_buf();
    for _ in 0..256 {
        if !inside_path(scope, &ancestor) {
            break;
        }
        match fs::canonicalize(&ancestor) {
            Ok(physical) => {
                if is_protected_path(&physical, data_home, task_root) {
                    return Err(ResolveDocFailure::status("permission_denied"));
                }
                if !inside_path(scope, &physical) {
                    return Err(ResolveDocFailure::status("scope_denied"));
                }
                if ancestor != target && !physical.is_dir() {
                    return Err(ResolveDocFailure::status("not_found"));
                }
                let git_dir = if ancestor == target {
                    target.parent().unwrap_or(scope).to_path_buf()
                } else {
                    ancestor
                };
                return Ok(ResolvedDocument {
                    target: target.to_path_buf(),
                    root: scope.to_path_buf(),
                    git_directory: Some(git_dir),
                    preview_source: None,
                    expected_file_id: None,
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(ResolveDocFailure::status("permission_denied"));
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                if ancestor == scope {
                    return Err(ResolveDocFailure::status("workspace_unavailable"));
                }
                match ancestor.parent() {
                    Some(parent) => ancestor = parent.to_path_buf(),
                    None => return Err(ResolveDocFailure::status("scope_denied")),
                }
            }
            Err(_) => return Err(ResolveDocFailure::status("invalid_path")),
        }
    }
    Err(ResolveDocFailure::status("scope_denied"))
}

fn historical_alias_target(target: &Path) -> Option<PathBuf> {
    let mut ancestor = target.parent()?.to_path_buf();
    for _ in 0..256 {
        match fs::canonicalize(&ancestor) {
            Ok(canon) => {
                let rel = target.strip_prefix(&ancestor).ok()?;
                return Some(normalize_lexical(&canon.join(rel)));
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                let parent = ancestor.parent()?.to_path_buf();
                if parent == ancestor {
                    return None;
                }
                ancestor = parent;
            }
            Err(_) => return None,
        }
    }
    None
}

fn checked_file(
    target: &Path,
    scope: &Path,
    kind: &str,
    data_home: &Path,
    task_root: Option<&Path>,
) -> Result<ResolvedDocument, ResolveDocFailure> {
    if !inside_path(scope, target) {
        return Err(ResolveDocFailure::status("scope_denied"));
    }
    let canonical = match fs::canonicalize(target) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(ResolveDocFailure::status("permission_denied"));
        }
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Err(ResolveDocFailure::status("not_found"));
        }
        Err(_) => return Err(ResolveDocFailure::status("invalid_path")),
    };
    if is_protected_path(&canonical, data_home, task_root) {
        return Err(ResolveDocFailure::status("sensitive_path"));
    }
    if !inside_path(scope, &canonical) {
        return Err(ResolveDocFailure::with_error(
            "scope_denied",
            "symlink_escape",
        ));
    }
    let meta = match fs::metadata(&canonical) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(ResolveDocFailure::status("permission_denied"));
        }
        Err(_) => return Err(ResolveDocFailure::status("not_found")),
    };
    let ok_kind = if kind == "directory" {
        meta.is_dir()
    } else {
        meta.is_file()
    };
    if !ok_kind {
        return Err(ResolveDocFailure::status("not_file"));
    }
    Ok(ResolvedDocument {
        target: canonical,
        root: scope.to_path_buf(),
        git_directory: None,
        preview_source: None,
        expected_file_id: None,
    })
}

fn checked_target(
    target: &Path,
    scope: &Path,
    reference: &Value,
    data_home: &Path,
    task_root: Option<&Path>,
) -> Result<ResolvedDocument, ResolveDocFailure> {
    let norm = normalize_lexical(target);
    if is_protected_path(target, data_home, task_root)
        || is_protected_path(&norm, data_home, task_root)
    {
        return Err(ResolveDocFailure::status("sensitive_path"));
    }
    if reference.get("revision").is_none_or(Value::is_null) {
        let kind = reference
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("file");
        checked_file(&norm, scope, kind, data_home, task_root)
    } else {
        checked_historical_document_path(&norm, scope, data_home, task_root)
    }
}

fn scoped_target(
    target: &Path,
    scope: &Path,
    reference: &Value,
    known: &[PathBuf],
    data_home: &Path,
) -> Result<ResolvedDocument, ResolveDocFailure> {
    if !inside_path(scope, target) {
        return Err(ResolveDocFailure::status("scope_denied"));
    }
    let lexical_scope =
        most_specific_root(known, target, Some(scope)).unwrap_or_else(|| scope.to_path_buf());
    match checked_target(target, &lexical_scope, reference, data_home, None) {
        Ok(mut doc) => {
            doc.root = most_specific_root(known, &doc.target, Some(&lexical_scope))
                .unwrap_or(lexical_scope);
            Ok(doc)
        }
        Err(mut err) => {
            if err.status == "not_found" {
                err.attempted_root = Some(lexical_scope.to_string_lossy().to_string());
            }
            Err(err)
        }
    }
}

fn relative_target(base: &Path, raw: &str, scope: &Path) -> Option<PathBuf> {
    let target = normalize_lexical(&base.join(raw));
    if !inside_path(scope, &target) {
        return None;
    }
    let parts: Vec<&str> = raw.split('/').collect();
    if parts.contains(&"..") {
        let mut cursor = base.to_path_buf();
        for part in parts {
            cursor = normalize_lexical(&cursor.join(part));
            if !inside_path(scope, &cursor) {
                return None;
            }
        }
    }
    Some(target)
}

pub(crate) fn collect_registered_workspace_roots(ctx: &ServerContext) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push_path = |raw: &str| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        if seen.insert(trimmed.to_owned()) {
            roots.push(PathBuf::from(trimmed));
        }
    };

    let settings = read_settings(&ctx.config.data_home).unwrap_or_else(|_| json!({}));
    if let Some(arr) = settings.get("workspaces").and_then(Value::as_array) {
        for ws in arr {
            if let Some(p) = ws.as_str() {
                push_path(p);
            } else if let Some(obj) = ws.as_object() {
                if let Some(p) = obj.get("path").and_then(Value::as_str) {
                    push_path(p);
                }
                if let Some(linked) = obj.get("linkedFolders").and_then(Value::as_array) {
                    for folder in linked {
                        if let Some(fp) = folder.get("path").and_then(Value::as_str) {
                            push_path(fp);
                        }
                    }
                }
            }
        }
    }
    if let Some(active) = settings.get("activeWorkspace").and_then(Value::as_str) {
        push_path(active);
    }

    let registry = ProjectRegistry::new(&ctx.config.data_home);
    if let Ok(entries) = registry.list() {
        for entry in entries {
            push_path(&entry.path);
            push_path(&entry.real_path);
        }
    }
    roots
}

pub(crate) fn lookup_workspace_path(ctx: &ServerContext, workspace_id: &str) -> Option<PathBuf> {
    let registry = ProjectRegistry::new(&ctx.config.data_home);
    if let Ok(Some(entry)) = registry.get(workspace_id) {
        let p = if !entry.real_path.trim().is_empty() {
            &entry.real_path
        } else {
            &entry.path
        };
        if !p.trim().is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    let settings = read_settings(&ctx.config.data_home).unwrap_or_else(|_| json!({}));
    if let Some(arr) = settings.get("workspaces").and_then(Value::as_array) {
        for ws in arr {
            if ws.get("id").and_then(Value::as_str) == Some(workspace_id)
                && let Some(p) = ws.get("path").and_then(Value::as_str)
                && !p.trim().is_empty()
            {
                return Some(PathBuf::from(p));
            }
        }
    }
    None
}

fn read_goal_plan_json(data_home: &Path, plan_id: &str) -> Option<Value> {
    if !is_valid_id_token(plan_id) {
        return None;
    }
    // ADR 163: Matter plans are authoritative only in the Worker checkpoint.
    // A stale legacy file must never select a different worktree.
    if plan_id.starts_with("plan-matter-") {
        return peer_project_agent::SessionSupervisor::new(data_home, None)
            .read_plan(plan_id)
            .ok();
    }
    let plan_path = data_home.join("goal-plans").join(format!("{plan_id}.json"));
    let text = fs::read_to_string(plan_path).ok()?;
    serde_json::from_str(&text).ok()
}

fn resolve_task_document(
    ctx: &ServerContext,
    reference: &Value,
) -> Result<ResolvedDocument, ResolveDocFailure> {
    let task = reference
        .get("task")
        .and_then(Value::as_object)
        .ok_or_else(|| ResolveDocFailure::status("invalid_path"))?;
    let session_id = task
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| is_valid_id_token(s))
        .ok_or_else(|| ResolveDocFailure::status("invalid_path"))?;
    let plan_id = task
        .get("planId")
        .and_then(Value::as_str)
        .filter(|s| is_valid_id_token(s))
        .ok_or_else(|| ResolveDocFailure::status("invalid_path"))?;
    let workspace_id = reference["workspaceId"].as_str().unwrap_or("");

    let plan = read_goal_plan_json(&ctx.config.data_home, plan_id)
        .ok_or_else(|| ResolveDocFailure::status("scope_denied"))?;
    let origin = plan.get("delegationOrigin");
    if plan.get("planId").and_then(Value::as_str) != Some(plan_id)
        || origin
            .and_then(|o| o.get("workspaceId"))
            .and_then(Value::as_str)
            != Some(workspace_id)
        || origin
            .and_then(|o| o.get("sessionId"))
            .and_then(Value::as_str)
            != Some(session_id)
    {
        return Err(ResolveDocFailure::status("scope_denied"));
    }

    let binding = plan.get("deliveryBinding");
    let baseline = binding
        .and_then(|b| b.get("baselineCommit").or_else(|| b.get("baseCommit")))
        .and_then(Value::as_str)
        .or_else(|| plan.get("baseCommit").and_then(Value::as_str))
        .unwrap_or("");
    let recorded = if binding
        .and_then(|b| b.get("executionIsolation"))
        .and_then(Value::as_str)
        == Some("worktree")
    {
        binding
            .and_then(|b| b.get("worktreePath"))
            .and_then(Value::as_str)
    } else {
        binding
            .and_then(|b| b.get("targetWorkspacePath"))
            .and_then(Value::as_str)
    };
    let Some(recorded) = recorded else {
        return Err(ResolveDocFailure::status("workspace_unavailable"));
    };
    let recorded_path = Path::new(recorded);
    if !recorded_path.is_absolute() || !is_valid_git_commit_oid(baseline) {
        return Err(ResolveDocFailure::status("workspace_unavailable"));
    }
    let scope = fs::canonicalize(recorded_path)
        .map_err(|_| ResolveDocFailure::status("workspace_unavailable"))?;
    if !scope.is_dir() {
        return Err(ResolveDocFailure::status("workspace_unavailable"));
    }

    let mut base = scope.clone();
    if let Some(rel_to) = reference.get("relativeTo").and_then(Value::as_str) {
        let fake_ref = if reference.get("revision").is_some_and(|v| !v.is_null()) {
            json!({ "revision": true })
        } else {
            json!({})
        };
        let origin_doc = checked_target(
            Path::new(rel_to),
            &scope,
            &fake_ref,
            &ctx.config.data_home,
            Some(&scope),
        )
        .map_err(|_| ResolveDocFailure::status("scope_denied"))?;
        base = origin_doc.target.parent().unwrap_or(&scope).to_path_buf();
    }

    let raw = reference["path"].as_str().unwrap_or("").replace('\\', "/");
    let raw_path = Path::new(&raw);
    if !raw_path.is_absolute() {
        let target = relative_target(&base, &raw, &scope)
            .ok_or_else(|| ResolveDocFailure::status("scope_denied"))?;
        return checked_target(
            &target,
            &scope,
            reference,
            &ctx.config.data_home,
            Some(&scope),
        );
    }
    if raw.split('/').any(|p| p == "..") {
        return Err(ResolveDocFailure::status("scope_denied"));
    }
    if is_protected_path(raw_path, &ctx.config.data_home, Some(&scope))
        && !inside_path(recorded_path, raw_path)
    {
        return Err(ResolveDocFailure::status("sensitive_path"));
    }
    let mut target = raw_path.to_path_buf();
    if !inside_path(&scope, &target) {
        target = if reference.get("revision").is_some_and(|v| !v.is_null()) {
            historical_alias_target(&target)
                .ok_or_else(|| ResolveDocFailure::status("scope_denied"))?
        } else {
            fs::canonicalize(&target).map_err(|_| ResolveDocFailure::status("scope_denied"))?
        };
    }
    checked_target(
        &target,
        &scope,
        reference,
        &ctx.config.data_home,
        Some(&scope),
    )
}

pub(crate) fn resolve_bot_document_reference(
    ctx: &ServerContext,
    reference: &Value,
) -> Result<ResolvedDocument, ResolveDocFailure> {
    let Some(obj) = reference.as_object() else {
        return Err(ResolveDocFailure::status("invalid_path"));
    };
    let Some(workspace_id) = obj.get("workspaceId").and_then(Value::as_str) else {
        return Err(ResolveDocFailure::status("invalid_path"));
    };
    let Some(raw_path_str) = obj.get("path").and_then(Value::as_str) else {
        return Err(ResolveDocFailure::status("invalid_path"));
    };
    if raw_path_str.trim().is_empty()
        || raw_path_str.len() > 8192
        || has_control_chars(raw_path_str)
    {
        return Err(ResolveDocFailure::status("invalid_path"));
    }
    // Reject URI schemes like `file://`, `http://`, etc.
    if let Some(colon) = raw_path_str.find("://") {
        let scheme = &raw_path_str[..colon];
        if !scheme.is_empty()
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-' | b'_'))
        {
            return Err(ResolveDocFailure::status("invalid_path"));
        }
    }
    let kind = match obj.get("kind") {
        None | Some(Value::Null) => "file",
        Some(Value::String(k)) if k == "file" || k == "directory" => k.as_str(),
        _ => return Err(ResolveDocFailure::status("invalid_path")),
    };
    if let Some(m) = obj.get("metadataOnly")
        && !m.is_null()
        && !m.is_boolean()
    {
        return Err(ResolveDocFailure::status("invalid_path"));
    }
    let has_revision = obj.get("revision").is_some_and(|v| !v.is_null());
    if has_revision && (!is_git_document_revision(obj.get("revision")) || kind == "directory") {
        return Err(ResolveDocFailure::status("invalid_path"));
    }
    let relative_to = match obj.get("relativeTo") {
        None | Some(Value::Null) => None,
        Some(Value::String(s))
            if s.len() <= 8192 && !has_control_chars(s) && Path::new(s).is_absolute() =>
        {
            Some(s.replace('\\', "/"))
        }
        _ => return Err(ResolveDocFailure::status("invalid_path")),
    };

    let Some(workspace_path) = lookup_workspace_path(ctx, workspace_id) else {
        return Err(ResolveDocFailure::status("workspace_unavailable"));
    };

    if obj.get("task").is_some_and(|v| !v.is_null()) {
        return resolve_task_document(ctx, reference);
    }

    let root = fs::canonicalize(&workspace_path)
        .map_err(|_| ResolveDocFailure::status("workspace_unavailable"))?;
    let registered = collect_registered_workspace_roots(ctx);
    let mut known: Vec<PathBuf> = vec![root.clone()];
    for r in &registered {
        if let Ok(c) = fs::canonicalize(r)
            && !known.contains(&c)
        {
            known.push(c);
        }
    }

    let raw = raw_path_str.replace('\\', "/");
    let raw_as_path = Path::new(&raw);
    let is_abs = raw_as_path.is_absolute();
    if is_abs
        && (is_protected_path(raw_as_path, &ctx.config.data_home, None)
            || is_protected_path(&normalize_lexical(raw_as_path), &ctx.config.data_home, None))
    {
        return Err(ResolveDocFailure::status("sensitive_path"));
    }

    let parts: Vec<&str> = raw
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let qualified_knowledge = !is_abs && parts.first().is_some_and(|p| is_knowledge_name(p));
    let configuration = if qualified_knowledge {
        knowledge_configuration(&root, &ctx.config.data_home)
    } else {
        None
    };

    let mut companion: Option<PathBuf> = None;
    if let Some(cfg) = &configuration {
        companion = find_knowledge_root(
            &root,
            &registered,
            &ctx.config.data_home,
            false,
            false,
            Some(cfg),
        )?;
    }

    let abs_outside_known = is_abs && most_specific_root(&known, raw_as_path, None).is_none();
    let origin_outside_known = relative_to
        .as_deref()
        .is_some_and(|orig| most_specific_root(&known, Path::new(orig), None).is_none());
    if (abs_outside_known || origin_outside_known)
        && companion.is_none()
        && let Ok(Some(comp)) = find_knowledge_root(
            &root,
            &registered,
            &ctx.config.data_home,
            true,
            true,
            configuration.as_ref(),
        )
    {
        if !known.contains(&comp) {
            known.push(comp.clone());
        }
        companion = Some(comp);
    }

    if is_abs {
        if parts.contains(&"..") {
            return Err(ResolveDocFailure::status("scope_denied"));
        }
        let mut scope = most_specific_root(&known, raw_as_path, None);
        let mut target = raw_as_path.to_path_buf();
        if scope.is_none() {
            let mut lexical_candidates = vec![workspace_path.clone()];
            lexical_candidates.extend(registered.iter().cloned());
            if let Some(lexical_root) = most_specific_root(&lexical_candidates, raw_as_path, None)
                && let Ok(physical_root) = fs::canonicalize(&lexical_root)
                && known.contains(&physical_root)
                && let Ok(rel) = raw_as_path.strip_prefix(&lexical_root)
            {
                scope = Some(physical_root.clone());
                target = physical_root.join(rel);
            }
        }
        if scope.is_none() {
            target = if has_revision {
                historical_alias_target(raw_as_path)
                    .ok_or_else(|| ResolveDocFailure::status("scope_denied"))?
            } else {
                fs::canonicalize(raw_as_path)
                    .map_err(|_| ResolveDocFailure::status("scope_denied"))?
            };
            if is_protected_path(&target, &ctx.config.data_home, None) {
                return Err(ResolveDocFailure::status("sensitive_path"));
            }
            scope = most_specific_root(&known, &target, None);
        }
        let Some(scope) = scope else {
            return Err(ResolveDocFailure::status("scope_denied"));
        };
        return scoped_target(&target, &scope, reference, &known, &ctx.config.data_home);
    }

    if let Some(origin_str) = relative_to {
        let origin_path = Path::new(&origin_str);
        let Some(scope) = most_specific_root(&known, origin_path, None) else {
            return Err(ResolveDocFailure::status("scope_denied"));
        };
        let fake_ref = if has_revision {
            json!({ "revision": true })
        } else {
            json!({})
        };
        let origin_doc =
            checked_target(origin_path, &scope, &fake_ref, &ctx.config.data_home, None)
                .map_err(|_| ResolveDocFailure::status("scope_denied"))?;
        let base_dir = origin_doc.target.parent().unwrap_or(&scope);
        let target = relative_target(base_dir, &raw, &scope)
            .ok_or_else(|| ResolveDocFailure::status("scope_denied"))?;
        return scoped_target(&target, &scope, reference, &known, &ctx.config.data_home);
    }

    let first_part = parts.first().copied().unwrap_or("");
    let named: Vec<PathBuf> = known
        .iter()
        .filter(|base| {
            base.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(first_part))
        })
        .cloned()
        .collect();
    let local_target = relative_target(&root, &raw, &root)
        .ok_or_else(|| ResolveDocFailure::status("scope_denied"))?;

    if qualified_knowledge || !named.is_empty() {
        let prefix = root.join(first_part);
        let suffix = parts[1..].join("/");
        if relative_target(&prefix, &suffix, &prefix).is_none() {
            return Err(ResolveDocFailure::status("scope_denied"));
        }
        let local_prefix = match fs::symlink_metadata(&prefix) {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(ResolveDocFailure::status("permission_denied"));
            }
            Err(_) => return Err(ResolveDocFailure::status("invalid_path")),
        };
        if local_prefix {
            let prefix_scope =
                most_specific_root(&known, &prefix, Some(&root)).unwrap_or_else(|| root.clone());
            let local_res = scoped_target(
                &local_target,
                &prefix_scope,
                reference,
                &known,
                &ctx.config.data_home,
            );
            let is_not_found = local_res
                .as_ref()
                .err()
                .is_some_and(|e| e.status == "not_found");
            if !is_not_found || configuration.is_none() || raw.starts_with("./") {
                return local_res;
            }
        }
        if qualified_knowledge {
            let comp = match companion {
                Some(c) => c,
                None => find_knowledge_root(
                    &root,
                    &registered,
                    &ctx.config.data_home,
                    false,
                    false,
                    configuration.as_ref(),
                )?
                .ok_or_else(|| ResolveDocFailure::status("workspace_unavailable"))?,
            };
            let target = normalize_lexical(&comp.join(&suffix));
            return scoped_target(&target, &comp, reference, &known, &ctx.config.data_home);
        }
        if named.len() > 1 {
            return Err(ResolveDocFailure::status("ambiguous_path"));
        }
        let target = normalize_lexical(&named[0].join(&suffix));
        return scoped_target(&target, &named[0], reference, &known, &ctx.config.data_home);
    }

    let checked = scoped_target(
        &local_target,
        &root,
        reference,
        &known,
        &ctx.config.data_home,
    );
    if let Err(ref err) = checked
        && err.status == "not_found"
        && !raw.starts_with("./")
        && !raw.starts_with("../")
        && raw != "."
        && raw != ".."
        && kind != "directory"
        && !has_revision
    {
        let comp =
            find_knowledge_root(&root, &registered, &ctx.config.data_home, true, false, None)?;
        let mut search_roots = known.clone();
        if let Some(c) = comp
            && !search_roots.contains(&c)
        {
            search_roots.push(c);
        }
        let mut candidates = Vec::new();
        let mut seen_targets: HashSet<PathBuf> = HashSet::new();
        let mut denied = false;
        let file_ref = json!({ "kind": "file" });
        for scope in search_roots {
            if scope == root {
                continue;
            }
            let Some(target) = relative_target(&scope, &raw, &scope) else {
                continue;
            };
            match scoped_target(&target, &scope, &file_ref, &known, &ctx.config.data_home) {
                Ok(found) => {
                    if seen_targets.insert(found.target.clone()) {
                        candidates.push(json!({
                            "path": found.target.to_string_lossy().to_string(),
                            "root": found.root.to_string_lossy().to_string(),
                        }));
                        if candidates.len() >= 16 {
                            break;
                        }
                    }
                }
                Err(e) if e.status == "permission_denied" => denied = true,
                Err(_) => {}
            }
        }
        if !candidates.is_empty() {
            return Err(ResolveDocFailure {
                status: "relative_base_required".to_owned(),
                error: Some("relative_base_required".to_owned()),
                attempted_root: None,
                candidates: Some(candidates),
            });
        }
        if denied {
            return Err(ResolveDocFailure::status("permission_denied"));
        }
    }
    checked
}

/// Exact commit/tree/blob historical document reader (port of `git-document-reader.mjs`).
pub(crate) fn read_git_document(ctx: &ServerContext, reference: &Value, is_image: bool) -> Value {
    let empty = |status: &str| {
        json!({
            "ok": false,
            "status": status,
            "content": "",
            "dataUrl": "",
        })
    };
    if !is_git_document_revision(reference.get("revision"))
        || reference.get("kind").and_then(Value::as_str) == Some("directory")
        || !valid_expected_observation(reference.get("expectedObservation"))
    {
        return empty("invalid_ref");
    }

    let resolved = match resolve_bot_document_reference(ctx, reference) {
        Ok(r) => r,
        Err(err) => return empty(&err.status),
    };
    let git_dir = resolved.git_directory.as_deref().unwrap_or(&resolved.root);

    let top_out = match clean_git_command(git_dir)
        .args([
            "--no-lazy-fetch",
            "--no-replace-objects",
            "rev-parse",
            "--show-toplevel",
        ])
        .output()
    {
        Ok(o) if o.status.success() => o,
        Ok(_) => return empty("not_git_repo"),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return empty("permission_denied");
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return empty("version_unavailable"),
        Err(_) => return empty("error"),
    };
    let repo_raw = String::from_utf8_lossy(&top_out.stdout).trim().to_owned();
    let Ok(repo) = fs::canonicalize(&repo_raw) else {
        return empty("not_git_repo");
    };
    if !inside_path(&repo, &resolved.target) || !inside_path(&resolved.root, &resolved.target) {
        return empty("scope_denied");
    }

    let scope_id = document_identity(reference, &resolved.root, &resolved.target)["sourceId"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    let repo_str = repo.to_string_lossy().to_string();
    let repo_id_payload =
        serde_json::to_string(&json!(["peer-git-repository-v1", scope_id, repo_str]))
            .unwrap_or_default();
    let repository_id = sha256_prefixed(repo_id_payload.as_bytes());
    if let Some(exp_repo) = reference["revision"]["repositoryId"].as_str()
        && exp_repo != repository_id
    {
        return empty("source_changed");
    }

    let commit = reference["revision"]["commit"]
        .as_str()
        .unwrap_or("")
        .to_ascii_lowercase();
    let verify_arg = format!("{commit}^{{commit}}");
    let verified = match clean_git_command(&repo)
        .args([
            "--no-lazy-fetch",
            "--no-replace-objects",
            "rev-parse",
            "--verify",
            &verify_arg,
        ])
        .output()
    {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .trim()
            .to_ascii_lowercase(),
        _ => return empty("revision_unavailable"),
    };
    if verified != commit {
        return empty("revision_unavailable");
    }

    let rel_path = resolved
        .target
        .strip_prefix(&repo)
        .map(path_to_slash_string)
        .unwrap_or_default();
    let revision_json = json!({
        "kind": "git",
        "commit": commit,
        "repositoryId": repository_id,
        "path": rel_path,
    });
    let res_payload = serde_json::to_string(&json!([
        "peer-git-document-v1",
        repository_id,
        commit,
        rel_path
    ]))
    .unwrap_or_default();
    let identity = json!({
        "sourceId": repository_id,
        "relativePath": rel_path,
        "resourceId": sha256_prefixed(res_payload.as_bytes()),
    });
    if let Some(exp) = reference
        .get("expectedObservation")
        .filter(|v| !v.is_null())
        && exp.get("resourceId").and_then(Value::as_str) != identity["resourceId"].as_str()
    {
        return empty("source_changed");
    }

    let ls_out = match clean_git_command(&repo)
        .args([
            "--no-lazy-fetch",
            "--no-replace-objects",
            "--literal-pathspecs",
            "ls-tree",
            "-z",
            &commit,
            "--",
            &rel_path,
        ])
        .output()
    {
        Ok(o) if o.status.success() => o.stdout,
        _ => return empty("not_found"),
    };
    let entries: Vec<&[u8]> = ls_out
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .collect();
    if entries.is_empty() {
        return empty("not_found");
    }
    if entries.len() != 1 {
        return empty("invalid_path");
    }
    let entry_str = String::from_utf8_lossy(entries[0]);
    let Some((meta_part, path_part)) = entry_str.split_once('\t') else {
        return empty("invalid_path");
    };
    if path_part != rel_path {
        return empty("invalid_path");
    }
    let meta_fields: Vec<&str> = meta_part.split(' ').collect();
    if meta_fields.len() != 3 || !is_valid_git_commit_oid(meta_fields[2]) {
        return empty("invalid_path");
    }
    let (mode, kind, blob_oid) = (meta_fields[0], meta_fields[1], meta_fields[2]);
    if kind == "tree" {
        return empty("not_file");
    }
    if !matches!(mode, "100644" | "100755") || kind != "blob" {
        return empty("unsupported_entry");
    }

    let size_out = match clean_git_command(&repo)
        .args([
            "--no-lazy-fetch",
            "--no-replace-objects",
            "cat-file",
            "-s",
            blob_oid,
        ])
        .output()
    {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_owned(),
        _ => return empty("error"),
    };
    let Ok(size) = size_out.parse::<usize>() else {
        return empty("error");
    };
    let metadata_only = reference.get("metadataOnly").and_then(Value::as_bool) == Some(true);
    let limit =
        if is_image || (metadata_only && image_mime_from_path(Path::new(&rel_path)).is_some()) {
            DEFAULT_MAX_IMAGE_FILE_BYTES
        } else {
            DEFAULT_MAX_TEXT_FILE_BYTES
        };
    if size > limit {
        return json!({
            "ok": false,
            "status": "too_large",
            "content": "",
            "dataUrl": "",
            "size": size,
        });
    }

    let resolved_path_str = resolved.target.to_string_lossy().to_string();
    let resolved_from_str = resolved.root.to_string_lossy().to_string();
    if metadata_only {
        return json!({
            "ok": true,
            "status": "ok",
            "content": "",
            "dataUrl": "",
            "metadataOnly": true,
            "resolvedPath": resolved_path_str,
            "resolvedFrom": resolved_from_str,
            "revision": revision_json,
            "identity": identity,
            "size": size,
        });
    }

    let mime_type = if is_image {
        match image_mime_from_path(Path::new(&rel_path)) {
            Some(m) => Some(m),
            None => return empty("unsupported_type"),
        }
    } else {
        None
    };

    let blob_out = match clean_git_command(&repo)
        .args([
            "--no-lazy-fetch",
            "--no-replace-objects",
            "cat-file",
            "blob",
            blob_oid,
        ])
        .output()
    {
        Ok(o) if o.status.success() => o.stdout,
        _ => return empty("error"),
    };
    if blob_out.len() != size {
        return empty("error");
    }
    if blob_out.len() > limit {
        return json!({
            "ok": false,
            "status": "too_large",
            "content": "",
            "dataUrl": "",
            "size": blob_out.len(),
        });
    }
    let content_version = sha256_prefixed(&blob_out);
    let mut observation = identity.clone();
    observation["contentVersion"] = json!(content_version);
    if let Some(exp_ver) = reference
        .get("expectedObservation")
        .and_then(|e| e.get("contentVersion"))
        .and_then(Value::as_str)
        && exp_ver != content_version
    {
        return json!({
            "ok": false,
            "status": "version_changed",
            "content": "",
            "dataUrl": "",
            "resolvedPath": resolved_path_str,
            "resolvedFrom": resolved_from_str,
            "revision": revision_json,
            "identity": identity,
            "size": size,
            "observation": observation,
        });
    }
    if !is_image && is_binary_buffer(&blob_out) {
        return empty("binary");
    }
    if let Some(mime) = mime_type {
        let b64 = BASE64_STANDARD.encode(&blob_out);
        json!({
            "ok": true,
            "status": "ok",
            "dataUrl": format!("data:{mime};base64,{b64}"),
            "mimeType": mime,
            "resolvedPath": resolved_path_str,
            "resolvedFrom": resolved_from_str,
            "revision": revision_json,
            "identity": identity,
            "size": size,
            "observation": observation,
        })
    } else {
        json!({
            "ok": true,
            "status": "ok",
            "content": String::from_utf8_lossy(&blob_out).to_string(),
            "resolvedPath": resolved_path_str,
            "resolvedFrom": resolved_from_str,
            "revision": revision_json,
            "identity": identity,
            "size": size,
            "observation": observation,
        })
    }
}

/// Read a bounded snapshot from an authorized preview file, verifying dev/ino identity
/// before and after read so a file swap produces `source_changed`.
pub(crate) fn read_preview_bytes(
    target: &Path,
    expected_id: (u64, u64),
    limit: usize,
) -> Result<Vec<u8>, &'static str> {
    let sym = fs::symlink_metadata(target).map_err(|_| "source_changed")?;
    if !sym.file_type().is_file() {
        return Err("source_changed");
    }
    let canon = fs::canonicalize(target).map_err(|_| "source_changed")?;
    if canon != target {
        return Err("source_changed");
    }
    let mut file = fs::File::open(target).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            "permission_denied"
        } else {
            "source_changed"
        }
    })?;
    let before = file.metadata().map_err(|_| "source_changed")?;
    if !before.is_file() || metadata_file_id(&before) != expected_id {
        return Err("source_changed");
    }
    let mut buf = Vec::with_capacity((before.len() as usize).min(limit) + 1);
    file.by_ref()
        .take((limit as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "error")?;
    let after = file.metadata().map_err(|_| "source_changed")?;
    if metadata_file_id(&after) != expected_id {
        return Err("source_changed");
    }
    if buf.len() <= limit
        && (after.len() as usize != buf.len() || after.modified().ok() != before.modified().ok())
    {
        return Err("source_changed");
    }
    Ok(buf)
}

#[cfg(unix)]
pub(crate) fn metadata_file_id(meta: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
pub(crate) fn metadata_file_id(meta: &fs::Metadata) -> (u64, u64) {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    (meta.len(), mtime)
}

/// Compare approved snapshot bytes with Git blobs without letting Git read the live working file.
pub(crate) fn read_preview_diff(
    target: &Path,
    working: &[u8],
    comparison: Option<&str>,
    max_bytes: usize,
) -> Value {
    let fail = |status: &str| json!({ "ok": false, "status": status, "diffText": "" });
    if working.len() > max_bytes {
        return fail("too_large");
    }
    let ext = target
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    if is_binary_buffer(working) || PACKAGED_DOCUMENT_EXTENSIONS.contains(&ext.as_str()) {
        return fail("binary");
    }
    let parent = target.parent().unwrap_or(target);
    let top_out = match clean_git_command(parent)
        .args(["--no-optional-locks", "rev-parse", "--show-toplevel"])
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => return fail("not_git_repo"),
    };
    let Ok(repo) = fs::canonicalize(String::from_utf8_lossy(&top_out.stdout).trim()) else {
        return fail("not_git_repo");
    };
    if !inside_path(&repo, target) {
        return fail("scope_denied");
    }
    let rel = target
        .strip_prefix(&repo)
        .map(path_to_slash_string)
        .unwrap_or_default();
    let spec = format!(":(literal){rel}");

    let read_blob = |listing: &[u8]| -> Result<Vec<u8>, &'static str> {
        if listing.is_empty() {
            return Ok(Vec::new());
        }
        let entries: Vec<&[u8]> = listing
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .collect();
        if entries.len() != 1 {
            return Err("unsupported_entry");
        }
        let text = String::from_utf8_lossy(entries[0]);
        let Some((head, _)) = text.split_once('\t') else {
            return Err("unsupported_entry");
        };
        let parts: Vec<&str> = head.split_whitespace().collect();
        let (mode, oid) = match parts.as_slice() {
            [m, o, _] if is_valid_git_commit_oid(o) => (*m, *o),
            [m, "blob", o] if is_valid_git_commit_oid(o) => (*m, *o),
            _ => return Err("unsupported_entry"),
        };
        if !matches!(mode, "100644" | "100755") {
            return Err("unsupported_entry");
        }
        let size_out = clean_git_command(&repo)
            .args(["--no-optional-locks", "cat-file", "-s", oid])
            .output()
            .map_err(|_| "error")?;
        if !size_out.status.success() {
            return Err("error");
        }
        let size = String::from_utf8_lossy(&size_out.stdout)
            .trim()
            .parse::<usize>()
            .map_err(|_| "error")?;
        if size > max_bytes {
            return Err("too_large");
        }
        let blob = clean_git_command(&repo)
            .args(["--no-optional-locks", "cat-file", "blob", oid])
            .output()
            .map_err(|_| "error")?;
        if !blob.status.success() {
            return Err("error");
        }
        Ok(blob.stdout)
    };

    let index_out = match clean_git_command(&repo)
        .args([
            "--no-optional-locks",
            "ls-files",
            "--stage",
            "-z",
            "--",
            &spec,
        ])
        .output()
    {
        Ok(o) if o.status.success() => o.stdout,
        _ => return fail("error"),
    };
    let index_bytes = match read_blob(&index_out) {
        Ok(b) => b,
        Err(status) => return fail(status),
    };

    let (before, after) = if comparison == Some("staged") {
        let head_oid = clean_git_command(&repo)
            .args([
                "--no-optional-locks",
                "rev-parse",
                "--verify",
                "--quiet",
                "HEAD",
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();
        let head_bytes = if head_oid.is_empty() {
            Vec::new()
        } else {
            let tree_out = match clean_git_command(&repo)
                .args([
                    "--no-optional-locks",
                    "ls-tree",
                    "-z",
                    &head_oid,
                    "--",
                    &spec,
                ])
                .output()
            {
                Ok(o) if o.status.success() => o.stdout,
                _ => return fail("error"),
            };
            match read_blob(&tree_out) {
                Ok(b) => b,
                Err(status) => return fail(status),
            }
        };
        (head_bytes, index_bytes)
    } else {
        (index_bytes, working.to_vec())
    };

    if is_binary_buffer(&before) || is_binary_buffer(&after) {
        return fail("binary");
    }
    if before == after {
        return json!({ "ok": true, "status": "no_changes", "diffText": "" });
    }

    let Ok(tmp) = tempfile::tempdir() else {
        return fail("error");
    };
    let before_file = tmp.path().join("before");
    let after_file = tmp.path().join("after");
    if fs::write(&before_file, &before).is_err() || fs::write(&after_file, &after).is_err() {
        return fail("error");
    }
    let diff_out = match clean_git_command(tmp.path())
        .args([
            "--no-optional-locks",
            "diff",
            "--no-index",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--",
            &before_file.to_string_lossy(),
            &after_file.to_string_lossy(),
        ])
        .output()
    {
        Ok(o) if matches!(o.status.code(), Some(0 | 1)) => o.stdout,
        _ => return fail("error"),
    };
    let raw_diff = String::from_utf8_lossy(&diff_out);
    let mut lines: Vec<String> = Vec::new();
    for line in raw_diff.lines() {
        if line.starts_with("diff --git ") {
            lines.push(format!("diff --git a/{rel} b/{rel}"));
        } else if line.starts_with("--- ") {
            lines.push(format!("--- a/{rel}"));
        } else if line.starts_with("+++ ") {
            lines.push(format!("+++ b/{rel}"));
        } else {
            lines.push(line.to_owned());
        }
    }
    let diff_text = if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    };
    if diff_text.len() > max_bytes {
        return fail("too_large");
    }
    let status = if comparison == Some("staged") {
        "staged"
    } else if !index_out.is_empty() {
        "modified"
    } else {
        "untracked"
    };
    json!({ "ok": true, "status": status, "diffText": diff_text })
}

// ---------------------------------------------------------------------------
// Volatile sender-owned single-file preview tokens (`file.request_preview`)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct PreviewContext {
    key: String,
    access_level: String,
    task: Option<Value>,
    task_root: Option<PathBuf>,
    task_from_path: bool,
}

#[derive(Clone)]
struct PreviewEntry {
    workspace_id: String,
    conversation_id: String,
    reference: Value,
    locator: String,
    target: PathBuf,
    file_id: (u64, u64),
    context_key: String,
    access_level: String,
    source: String,
    approved: bool,
    expires_at: Option<Instant>,
}

#[derive(Default)]
struct PreviewSession {
    records: HashMap<String, PreviewEntry>,
    order: Vec<String>,
}

#[derive(Default)]
pub(crate) struct DocumentPreviewStore {
    sessions: Mutex<HashMap<(u64, String), PreviewSession>>,
}

impl DocumentPreviewStore {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn remove_client(&self, client_id: u64) {
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|(cid, _), _| *cid != client_id);
    }

    pub(crate) fn revoke_sender(&self, client_id: u64, sender_key: &str) {
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&(client_id, sender_key.to_owned()));
    }

    pub(crate) fn shutdown(&self) {
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
    }

    fn remember(&self, owner: (u64, String), entry: PreviewEntry) -> Value {
        let approved = entry.approved;
        let path_str = entry.target.to_string_lossy().to_string();
        let source = entry.source.clone();
        let token = uuid::Uuid::new_v4().to_string();

        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let session = guard.entry(owner).or_default();
        let now = Instant::now();
        session
            .records
            .retain(|_, v| v.expires_at.is_none_or(|exp| exp > now));
        session.order.retain(|k| session.records.contains_key(k));
        while session.records.len() >= MAX_PREVIEW_ENTRIES_PER_SENDER {
            if let Some(oldest) = session.order.first().cloned() {
                session.order.remove(0);
                session.records.remove(&oldest);
            } else {
                break;
            }
        }
        session.order.push(token.clone());
        session.records.insert(token.clone(), entry);

        if approved {
            json!({
                "ok": true,
                "status": "allowed",
                "token": token,
                "path": path_str,
                "source": source,
            })
        } else {
            json!({
                "ok": false,
                "status": "scope_denied",
                "canRequestSingleFilePreview": true,
                "challenge": token,
                "path": path_str,
            })
        }
    }

    pub(crate) fn request(&self, ctx: &ServerContext, sender_key: &str, params: &Value) -> Value {
        let denied = || json!({ "ok": false, "status": "scope_denied" });
        let Some(reference) = params.get("reference") else {
            return denied();
        };
        if !valid_preview_reference(reference) {
            return denied();
        }
        let Some(conversation_id) = params.get("conversationId").and_then(Value::as_str) else {
            return denied();
        };
        if !valid_preview_id(conversation_id) {
            return denied();
        }
        if let Some(msg_id) = params.get("messageId").filter(|v| !v.is_null())
            && !msg_id.as_str().is_some_and(valid_preview_id)
        {
            return denied();
        }
        if let Some(ev_ref) = params.get("evidenceRef").filter(|v| !v.is_null())
            && !ev_ref.as_str().is_some_and(|s| s.len() <= 1024)
        {
            return denied();
        }

        let Some(preview_ctx) = current_preview_context(ctx, reference, conversation_id) else {
            return denied();
        };
        let owner_key = (ctx.client_id(), sender_key.to_owned());
        let workspace_id = reference["workspaceId"].as_str().unwrap_or("");
        let locator = reference["path"].as_str().unwrap_or("");

        if let Some(challenge) = params.get("challenge").and_then(Value::as_str) {
            let entry = {
                let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
                let Some(session) = guard.get_mut(&owner_key) else {
                    return denied();
                };
                let existing = session.records.get(challenge).cloned();
                match existing {
                    Some(e)
                        if !e.approved
                            && e.expires_at.is_none_or(|exp| exp > Instant::now())
                            && e.workspace_id == workspace_id
                            && e.conversation_id == conversation_id
                            && e.locator == locator
                            && e.context_key == preview_ctx.key
                            && e.access_level == preview_ctx.access_level =>
                    {
                        session.records.remove(challenge);
                        session.order.retain(|k| k != challenge);
                        e
                    }
                    _ => return denied(),
                }
            };
            let inspected = match inspect_preview_file(
                Path::new(&entry.locator),
                &ctx.config.data_home,
                preview_ctx.task_root.as_deref(),
            ) {
                Ok(info) => info,
                Err(status) => return json!({ "ok": false, "status": status }),
            };
            if inspected.0 != entry.target || inspected.1 != entry.file_id {
                return json!({ "ok": false, "status": "source_changed" });
            }
            return self.remember(
                owner_key,
                PreviewEntry {
                    approved: true,
                    expires_at: None,
                    ..entry
                },
            );
        }

        let scoped_ref = if let Some(task) = &preview_ctx.task {
            let mut r = reference.clone();
            r["task"] = task.clone();
            r
        } else {
            reference.clone()
        };
        let scoped = resolve_bot_document_reference(ctx, &scoped_ref);
        if scoped.is_ok() && !preview_ctx.task_from_path {
            return json!({ "ok": true, "status": "scoped" });
        }
        let may_preview_outside = match &scoped {
            Ok(_) => true,
            Err(err) => {
                (err.status == "scope_denied" && err.error.as_deref() != Some("symlink_escape"))
                    || (preview_ctx.task.is_some() && err.status == "workspace_unavailable")
            }
        };
        if !may_preview_outside {
            let status = scoped
                .err()
                .map(|e| e.status)
                .unwrap_or_else(|| "scope_denied".to_owned());
            return json!({ "ok": false, "status": status });
        }

        let (target, file_id) = match inspect_preview_file(
            Path::new(locator),
            &ctx.config.data_home,
            preview_ctx.task_root.as_deref(),
        ) {
            Ok(info) => info,
            Err(status) => return json!({ "ok": false, "status": status }),
        };

        let source = if (preview_ctx.task_from_path && scoped.is_ok())
            || crate::fs_rpc::git::contains_document_worktree(ctx, workspace_id, &target)
        {
            "worktree".to_owned()
        } else {
            "external".to_owned()
        };
        let approved = source == "worktree" || preview_ctx.access_level == "full_local";
        self.remember(
            owner_key,
            PreviewEntry {
                workspace_id: workspace_id.to_owned(),
                conversation_id: conversation_id.to_owned(),
                reference: reference.clone(),
                locator: locator.to_owned(),
                target,
                file_id,
                context_key: preview_ctx.key,
                access_level: preview_ctx.access_level,
                source,
                approved,
                expires_at: if approved {
                    None
                } else {
                    Some(Instant::now() + CHALLENGE_TTL)
                },
            },
        )
    }

    pub(crate) fn resolve(
        &self,
        ctx: &ServerContext,
        sender_key: &str,
        reference: &Value,
        token: &str,
    ) -> Result<ResolvedDocument, ResolveDocFailure> {
        if !valid_preview_reference(reference) {
            return Err(ResolveDocFailure::status("scope_denied"));
        }
        let owner_key = (ctx.client_id(), sender_key.to_owned());
        let entry = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let Some(session) = guard.get(&owner_key) else {
                return Err(ResolveDocFailure::status("scope_denied"));
            };
            session.records.get(token).cloned()
        };
        let Some(entry) = entry else {
            return Err(ResolveDocFailure::status("scope_denied"));
        };
        let workspace_id = reference["workspaceId"].as_str().unwrap_or("");
        let req_path = reference["path"].as_str().unwrap_or("");
        if !entry.approved
            || entry.expires_at.is_some_and(|exp| exp <= Instant::now())
            || entry.workspace_id != workspace_id
            || (req_path != entry.locator && req_path != entry.target.to_string_lossy())
        {
            return Err(ResolveDocFailure::status("scope_denied"));
        }
        let Some(current) = current_preview_context(ctx, &entry.reference, &entry.conversation_id)
        else {
            return Err(ResolveDocFailure::status("scope_denied"));
        };
        if current.key != entry.context_key || current.access_level != entry.access_level {
            return Err(ResolveDocFailure::status("scope_denied"));
        }
        let (target, file_id) = inspect_preview_file(
            Path::new(&entry.locator),
            &ctx.config.data_home,
            current.task_root.as_deref(),
        )
        .map_err(ResolveDocFailure::status)?;
        if target != entry.target || file_id != entry.file_id {
            return Err(ResolveDocFailure::status("source_changed"));
        }
        let root = target.parent().unwrap_or(&target).to_path_buf();
        Ok(ResolvedDocument {
            target,
            root,
            git_directory: None,
            preview_source: Some(entry.source),
            expected_file_id: Some(file_id),
        })
    }
}

fn valid_preview_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
}

fn valid_preview_reference(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    let Some(ws) = obj.get("workspaceId").and_then(Value::as_str) else {
        return false;
    };
    if !valid_preview_id(ws) {
        return false;
    }
    let Some(path_str) = obj.get("path").and_then(Value::as_str) else {
        return false;
    };
    if path_str.len() > 8192
        || has_control_chars(path_str)
        || !Path::new(path_str).is_absolute()
        || path_str.split(['/', '\\']).any(|p| p == "..")
    {
        return false;
    }
    if obj.get("relativeTo").is_some_and(|v| !v.is_null())
        || obj.get("revision").is_some_and(|v| !v.is_null())
    {
        return false;
    }
    if let Some(kind) = obj.get("kind").filter(|v| !v.is_null())
        && kind.as_str() != Some("file")
    {
        return false;
    }
    #[cfg(not(windows))]
    {
        !path_str.starts_with("//")
    }
    #[cfg(windows)]
    {
        true
    }
}

fn inspect_preview_file(
    locator: &Path,
    data_home: &Path,
    task_root: Option<&Path>,
) -> Result<(PathBuf, (u64, u64)), &'static str> {
    if is_protected_path(locator, data_home, task_root) {
        return Err("sensitive_path");
    }
    let target = fs::canonicalize(locator).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => "not_found",
        std::io::ErrorKind::PermissionDenied => "permission_denied",
        _ => "invalid_path",
    })?;
    if is_protected_path(&target, data_home, task_root) {
        return Err("sensitive_path");
    }
    let meta = fs::metadata(&target).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => "not_found",
        std::io::ErrorKind::PermissionDenied => "permission_denied",
        _ => "invalid_path",
    })?;
    if !meta.is_file() {
        return Err("not_file");
    }
    // Check readability by opening read-only.
    fs::File::open(&target).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => "permission_denied",
        std::io::ErrorKind::NotFound => "not_found",
        _ => "invalid_path",
    })?;
    Ok((target, metadata_file_id(&meta)))
}

fn current_preview_context(
    ctx: &ServerContext,
    reference: &Value,
    parent_conversation_id: &str,
) -> Option<PreviewContext> {
    let workspace_id = reference.get("workspaceId").and_then(Value::as_str)?;
    let profile = ctx.project_host.host().profiles().read(workspace_id)?;
    if !profile.is_active() {
        return None;
    }
    if profile.agent_conversation_id.as_deref() != Some(parent_conversation_id) {
        return None;
    }
    let policy_resp =
        crate::project_bot::read_workspace_access_policy(&ctx.config.data_home, workspace_id);
    if policy_resp.get("ok").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let access_policy = policy_resp.get("policy")?;
    let access_level = access_policy
        .get("accessLevel")
        .and_then(Value::as_str)
        .unwrap_or("ask_before_local")
        .to_owned();
    let revision = access_policy
        .get("revision")
        .and_then(|v| {
            v.as_u64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_owned))
        })
        .unwrap_or_else(|| "0".into());
    let base_key = format!("{workspace_id}:{parent_conversation_id}:{revision}");

    if let Some(task_val) = reference.get("task").filter(|v| !v.is_null()) {
        let plan_id = task_val.get("planId").and_then(Value::as_str)?;
        let session_id = task_val.get("sessionId").and_then(Value::as_str)?;
        let plan = read_goal_plan_json(&ctx.config.data_home, plan_id)?;
        let origin = plan.get("delegationOrigin")?;
        if origin.get("workspaceId").and_then(Value::as_str) != Some(workspace_id)
            || origin.get("parentConversationId").and_then(Value::as_str)
                != Some(parent_conversation_id)
            || origin.get("sessionId").and_then(Value::as_str) != Some(session_id)
        {
            return None;
        }
        let task_root = plan
            .get("deliveryBinding")
            .filter(|b| b.get("executionIsolation").and_then(Value::as_str) == Some("worktree"))
            .and_then(|b| b.get("worktreePath"))
            .and_then(Value::as_str)
            .and_then(|p| fs::canonicalize(p).ok());
        let root_key = task_root
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "undefined".to_owned());
        return Some(PreviewContext {
            key: format!("{base_key}:{plan_id}:{root_key}"),
            access_level,
            task: Some(json!({ "sessionId": session_id, "planId": plan_id })),
            task_root,
            task_from_path: false,
        });
    }

    let managed_root = ctx.config.data_home.join("goal-plans").join("worktrees");
    let physical_managed = fs::canonicalize(&managed_root).ok();
    let ref_path = Path::new(reference.get("path").and_then(Value::as_str)?);
    let wt_root = [Some(managed_root.as_path()), physical_managed.as_deref()]
        .into_iter()
        .flatten()
        .find(|r| inside_path(r, ref_path));
    if let Some(wroot) = wt_root
        && let Ok(rel) = ref_path.strip_prefix(wroot)
        && let Some(plan_id) = rel.components().next().and_then(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        && is_valid_id_token(plan_id)
        && let Some(plan) = read_goal_plan_json(&ctx.config.data_home, plan_id)
        && let Some(origin) = plan.get("delegationOrigin")
        && origin.get("workspaceId").and_then(Value::as_str) == Some(workspace_id)
        && origin.get("parentConversationId").and_then(Value::as_str)
            == Some(parent_conversation_id)
        && let Some(session_id) = origin.get("sessionId").and_then(Value::as_str)
        && let Some(task_root) = plan
            .get("deliveryBinding")
            .filter(|b| b.get("executionIsolation").and_then(Value::as_str) == Some("worktree"))
            .and_then(|b| b.get("worktreePath"))
            .and_then(Value::as_str)
            .and_then(|p| fs::canonicalize(p).ok())
        && let Ok(abs_target) = fs::canonicalize(ref_path)
        && inside_path(&task_root, &abs_target)
    {
        return Some(PreviewContext {
            key: format!("{base_key}:{plan_id}:{}", task_root.to_string_lossy()),
            access_level,
            task: Some(json!({ "sessionId": session_id, "planId": plan_id })),
            task_root: Some(task_root),
            task_from_path: true,
        });
    }

    Some(PreviewContext {
        key: base_key,
        access_level,
        task: None,
        task_root: None,
        task_from_path: false,
    })
}

#[test]
fn matter_document_never_resolves_a_shadow_plan() {
    let home = tempfile::tempdir().unwrap();
    let plans = home.path().join("goal-plans");
    std::fs::create_dir(&plans).unwrap();
    for id in ["plan-ordinary", "plan-matter-stale"] {
        std::fs::write(
            plans.join(format!("{id}.json")),
            json!({"planId":id}).to_string(),
        )
        .unwrap();
    }
    assert!(read_goal_plan_json(home.path(), "plan-matter-stale").is_none());
    assert_eq!(
        read_goal_plan_json(home.path(), "plan-ordinary").unwrap()["planId"],
        "plan-ordinary"
    );
}
