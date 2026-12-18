//! Classic Skills & 3-Marketplace RPC domain handlers (`classic.skills.*`, ADR 165 Wave 2A).
//!
//! Covers all 25 channels:
//! - Core CRUD (10): `list`, `getDetail`, `refresh`, `saveFromPrompt`, `enable`, `disable`,
//!   `listAvailable`, `link`, `unlink`, `uninstall`
//! - Install targets & ZIP upload (2): `install_targets`, `upload_zip`
//! - Builtin Marketplace (3): `marketplace_list`, `marketplace_detail`, `marketplace_install`
//! - SkillHub Marketplace (6): `skillhub_query`, `skillhub_detail`, `skillhub_status`,
//!   `skillhub_sync`, `skillhub_install`, `skillhub_categories`
//! - Qoder Skill Marketplace — ADR 136 preserved intact (4): `qoder_query`, `qoder_detail`,
//!   `qoder_install`, `qoder_taxonomies`

use crate::{protocol::RpcError, server::ServerContext, settings_rpc::read_settings};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use peer_project_agent::{BotProfileStore, ProjectRegistry, is_valid_workspace_id};
use peer_protocol::prompt_skill::{PromptSkillScope, SavePromptSkill};
use peer_runtime::skills_marketplace::{
    self, PreparedSkillPackage, SkillInstallOptions, qoder, skillhub,
};
use peer_store::{ConversationStore, StoreError, skill_manage};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// In-memory marketplace state owned by `CoreEngine` (SkillHub last query status + optional
/// builtin catalog root hint).
pub struct SkillsMarketState {
    skillhub_status: Mutex<Value>,
    catalog_root: Mutex<Option<PathBuf>>,
}

impl Default for SkillsMarketState {
    fn default() -> Self {
        Self::new()
    }
}

impl SkillsMarketState {
    pub fn new() -> Self {
        let env_root = std::env::var("PEER_MARKETPLACE_ROOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        Self {
            skillhub_status: Mutex::new(skillhub::empty_status()),
            catalog_root: Mutex::new(env_root),
        }
    }

    pub fn set_catalog_root(&self, root: PathBuf) {
        if let Ok(mut g) = self.catalog_root.lock() {
            *g = Some(root);
        }
    }

    pub fn resolve_catalog_root(&self, override_root: Option<&str>) -> Option<PathBuf> {
        if let Some(r) = override_root.map(str::trim).filter(|s| !s.is_empty()) {
            let p = PathBuf::from(r);
            self.set_catalog_root(p.clone());
            return Some(p);
        }
        self.catalog_root.lock().ok().and_then(|g| g.clone())
    }

    pub fn get_skillhub_status(&self) -> Value {
        self.skillhub_status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| skillhub::empty_status())
    }

    pub fn set_skillhub_status(&self, status: Value) {
        if let Ok(mut g) = self.skillhub_status.lock() {
            *g = status;
        }
    }
}

// ---------------------------------------------------------------------------
// Core CRUD helpers & handlers
// ---------------------------------------------------------------------------

pub fn handle_save_from_prompt(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let request: SavePromptSkill = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("Invalid skills.saveFromPrompt params"))?;
    let root = match &request.destination {
        PromptSkillScope::Global => ctx.config.data_home.clone(),
        PromptSkillScope::Workspace { workspace_id } => {
            let project = ctx
                .project_host
                .host()
                .registry()
                .get(workspace_id)
                .map_err(|_| RpcError::internal_error("PROJECT_REGISTRY_UNAVAILABLE"))?;
            let Some(project) = project else {
                return Ok(json!({ "ok": false, "code": "NOT_FOUND" }));
            };
            PathBuf::from(project.real_path)
        }
    };
    let source = &request.source;
    let public = match (
        source.conversation_id.as_deref(),
        source.group_chat_id.as_deref(),
    ) {
        (Some(id), None) => match ConversationStore::new(&ctx.config.data_home)
            .read_committed_message(id, &source.message_id)
        {
            Ok(snapshot) => snapshot.history.messages.iter().any(|message| {
                matches!(message["role"].as_str(), Some("user" | "assistant"))
                    && matches!(
                        message["kind"].as_str(),
                        None | Some("user_input" | "agent_reply")
                    )
                    && message["content"]
                        .as_str()
                        .is_some_and(|content| !content.trim().is_empty())
            }),
            Err(StoreError::NotFound | StoreError::InvalidInput) => {
                peer_store::matter::v10::MatterKernelV10::open_live(&ctx.config.data_home)
                    .ok()
                    .and_then(|k| k.logical_workspace(id).ok().flatten())
                    .and_then(|w| {
                        ctx.project_host
                            .host()
                            .directory()
                            .committed_bot_message(&w, Some(id), &source.message_id)
                            .ok()
                    })
                    .is_some_and(|m| {
                        matches!(m["kind"].as_str(), Some("user_input" | "agent_reply"))
                            && m["content"]
                                .as_str()
                                .is_some_and(|content| !content.trim().is_empty())
                    })
            }
            Err(error) => return Err(map_store_error(error)),
        },
        (None, Some(group)) => {
            peer_project_agent::group_chat::GroupChatOrchestrator::new(&ctx.config.data_home)
                .has_public_message(group, &source.message_id)
                .unwrap_or(false)
        }
        _ => {
            return Ok(json!({ "ok": false, "code": "INVALID_SKILL_SOURCE" }));
        }
    };
    if !public {
        return Ok(json!({ "ok": false, "code": "NOT_FOUND" }));
    }
    skill_manage::save_from_prompt(&root, &request).map_err(map_store_error)
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

fn map_store_error(err: StoreError) -> RpcError {
    match err {
        StoreError::InvalidInput | StoreError::OutOfScope => RpcError::invalid_params(err.code()),
        _ => RpcError::internal_error(err.code()),
    }
}

fn workspace_path_ref(opt: &Option<Option<String>>) -> Option<Option<&Path>> {
    opt.as_ref().map(|inner| inner.as_deref().map(Path::new))
}

fn resolve_active_workspace(ctx: &ServerContext, explicit: Option<String>) -> Option<String> {
    if explicit.is_some() {
        return explicit.filter(|s| !s.trim().is_empty());
    }
    read_settings(&ctx.config.data_home).ok().and_then(|s| {
        s.get("activeWorkspace")
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty())
            .map(str::to_owned)
    })
}

fn default_borrow_source_roots() -> Vec<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| vec![PathBuf::from(h).join(".agents").join("skills")])
        .unwrap_or_default()
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListSkillsParams {
    #[serde(default)]
    active_workspace: Option<String>,
    #[serde(default)]
    workspace_paths: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkillTargetParams {
    skill_id: String,
    #[serde(default)]
    active_workspace: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    workspace_path: Option<Option<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SourceRootsParams {
    #[serde(default)]
    source_roots: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkSkillParams {
    skill_id: String,
    #[serde(default)]
    source_roots: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkillIdOnlyParams {
    skill_id: String,
}

pub fn handle_list(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: ListSkillsParams = if params_val.is_null() {
        ListSkillsParams::default()
    } else {
        serde_json::from_value(params_val)
            .map_err(|err| RpcError::invalid_params(format!("Invalid skills.list params: {err}")))?
    };
    let active_ws = resolve_active_workspace(ctx, params.active_workspace);
    let ws_paths: Option<Vec<PathBuf>> = params
        .workspace_paths
        .map(|items| items.into_iter().map(PathBuf::from).collect());
    skill_manage::list_skills(
        &ctx.config.data_home,
        active_ws.as_deref().map(Path::new),
        ws_paths.as_deref(),
    )
    .map_err(map_store_error)
}

pub fn handle_get_detail(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: SkillTargetParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid skills.getDetail params: {err}"))
    })?;
    let active_ws = resolve_active_workspace(ctx, params.active_workspace);
    let detail = skill_manage::get_skill_detail(
        &ctx.config.data_home,
        &params.skill_id,
        active_ws.as_deref().map(Path::new),
        workspace_path_ref(&params.workspace_path),
    )
    .map_err(map_store_error)?;
    Ok(detail.unwrap_or(Value::Null))
}

pub fn handle_set_enabled(
    ctx: &ServerContext,
    params_val: Value,
    enabled: bool,
) -> Result<Value, RpcError> {
    let params: SkillTargetParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid skills enable/disable params: {err}"))
    })?;
    let active_ws = resolve_active_workspace(ctx, params.active_workspace);
    skill_manage::set_skill_enabled(
        &ctx.config.data_home,
        &params.skill_id,
        enabled,
        active_ws.as_deref().map(Path::new),
        workspace_path_ref(&params.workspace_path),
    )
    .map_err(map_store_error)
}

pub fn handle_list_available(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: SourceRootsParams = if params_val.is_null() {
        SourceRootsParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid skills.listAvailable params: {err}"))
        })?
    };
    let roots: Vec<PathBuf> = if params.source_roots.is_empty() {
        default_borrow_source_roots()
    } else {
        params.source_roots.into_iter().map(PathBuf::from).collect()
    };
    skill_manage::list_available_skills(&ctx.config.data_home, &roots).map_err(map_store_error)
}

pub fn handle_link(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: LinkSkillParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid skills.link params: {err}")))?;
    let roots: Vec<PathBuf> = if params.source_roots.is_empty() {
        default_borrow_source_roots()
    } else {
        params.source_roots.into_iter().map(PathBuf::from).collect()
    };
    skill_manage::link_skill(&ctx.config.data_home, &params.skill_id, &roots)
        .map_err(map_store_error)
}

pub fn handle_unlink(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: SkillIdOnlyParams = serde_json::from_value(params_val)
        .map_err(|err| RpcError::invalid_params(format!("Invalid skills.unlink params: {err}")))?;
    skill_manage::unlink_skill(&ctx.config.data_home, &params.skill_id).map_err(map_store_error)
}

pub fn handle_uninstall(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: SkillTargetParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid skills.uninstall params: {err}"))
    })?;
    let active_ws = resolve_active_workspace(ctx, params.active_workspace);
    skill_manage::uninstall_skill(
        &ctx.config.data_home,
        &params.skill_id,
        active_ws.as_deref().map(Path::new),
        workspace_path_ref(&params.workspace_path),
    )
    .map_err(map_store_error)
}

// ---------------------------------------------------------------------------
// Skill Install Target Directory (100% parity with skill-install-target.mjs)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct InstallTargetEntry {
    id: String,
    workspace_id: String,
    name: String,
    path: String,
    unavailable_reason: Option<String>,
    available: bool,
    kind: &'static str,
    is_active: bool,
}

impl InstallTargetEntry {
    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".into(), Value::String(self.id.clone()));
        obj.insert(
            "workspaceId".into(),
            Value::String(self.workspace_id.clone()),
        );
        obj.insert("name".into(), Value::String(self.name.clone()));
        obj.insert("path".into(), Value::String(self.path.clone()));
        if let Some(ref reason) = self.unavailable_reason {
            obj.insert("unavailableReason".into(), Value::String(reason.clone()));
        }
        obj.insert("available".into(), Value::Bool(self.available));
        obj.insert("kind".into(), Value::String(self.kind.to_owned()));
        obj.insert("isActive".into(), Value::Bool(self.is_active));
        Value::Object(obj)
    }
}

struct TargetSnapshot {
    order: Vec<String>,
    targets: HashMap<String, InstallTargetEntry>,
    by_path: HashMap<String, String>,
}

fn path_key(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches(['/', '\\']);
    #[cfg(windows)]
    {
        trimmed.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_owned()
    }
}

fn check_directory_info(folder: &str) -> (String, Option<String>) {
    let p = Path::new(folder);
    match fs::canonicalize(p) {
        Ok(real) => {
            let real_str = real.to_string_lossy().into_owned();
            match fs::metadata(&real) {
                Ok(m) if m.is_dir() => match fs::read_dir(&real) {
                    Ok(_) => (real_str, None),
                    Err(_) => (
                        real_str,
                        Some("workspace_install_target_unreadable".to_owned()),
                    ),
                },
                Ok(_) => (
                    folder.to_owned(),
                    Some("workspace_install_target_not_directory".to_owned()),
                ),
                Err(e) => (
                    real_str,
                    Some(if e.kind() == std::io::ErrorKind::NotFound {
                        "workspace_install_target_missing".to_owned()
                    } else {
                        "workspace_install_target_unreadable".to_owned()
                    }),
                ),
            }
        }
        Err(e) => (
            folder.to_owned(),
            Some(if e.kind() == std::io::ErrorKind::NotFound {
                "workspace_install_target_missing".to_owned()
            } else {
                "workspace_install_target_unreadable".to_owned()
            }),
        ),
    }
}

fn build_install_target_snapshot(data_home: &Path, viewing_bot_id: Option<&str>) -> TargetSnapshot {
    let settings = read_settings(data_home).unwrap_or_else(|_| json!({}));
    let active_key = settings
        .get("activeWorkspace")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| path_key(&check_directory_info(s.trim()).0));

    let registry = ProjectRegistry::new(data_home);
    let profiles = BotProfileStore::new(data_home);

    let mut order: Vec<String> = Vec::new();
    let mut targets: HashMap<String, InstallTargetEntry> = HashMap::new();
    let mut by_path: HashMap<String, String> = HashMap::new();
    let mut registered_paths: HashMap<String, String> = HashMap::new();
    let mut paths_with_inactive_bot: HashSet<String> = HashSet::new();
    let mut historical_paths: HashSet<String> = HashSet::new();

    let mut add_target = |id: String,
                          name: String,
                          kind: &'static str,
                          dir_path: String,
                          unavailable_reason: Option<String>,
                          aliases: Vec<String>,
                          inactive_paths: &HashSet<String>| {
        if kind != "bot" && aliases.iter().any(|a| inactive_paths.contains(a)) {
            return;
        }
        let dk = path_key(&dir_path);
        let existing_id = if targets.contains_key(&id) {
            Some(id.clone())
        } else {
            by_path.get(&dk).cloned()
        };
        if let Some(eid) = existing_id {
            if let Some(existing) = targets.get(&eid)
                && path_key(&existing.path) != dk
            {
                return;
            }
            for alias in aliases {
                by_path.insert(alias, eid.clone());
            }
            return;
        }
        let fallback_name = Path::new(&dir_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&dir_path)
            .to_owned();
        let display = if name.trim().is_empty() {
            fallback_name
        } else {
            name.trim().to_owned()
        };
        let is_active = if let Some(bot_id) = viewing_bot_id {
            id == bot_id
        } else {
            active_key.as_deref() == Some(dk.as_str())
        };
        let entry = InstallTargetEntry {
            id: id.clone(),
            workspace_id: id.clone(),
            name: display,
            path: dir_path,
            available: unavailable_reason.is_none(),
            unavailable_reason,
            kind,
            is_active,
        };
        order.push(id.clone());
        targets.insert(id.clone(), entry);
        for alias in aliases {
            by_path.insert(alias, id.clone());
        }
    };

    if let Ok(entries) = registry.diagnostic_snapshot() {
        for entry in entries {
            let folder = entry.path.trim();
            if folder.is_empty() {
                continue;
            }
            let (real_path, unavail) = check_directory_info(folder);
            let mut aliases = vec![path_key(folder)];
            let rk = path_key(&real_path);
            if !aliases.contains(&rk) {
                aliases.push(rk);
            }
            for alias in &aliases {
                registered_paths.insert(alias.clone(), entry.workspace_id.clone());
            }
            for old in &entry.previous_paths {
                historical_paths.insert(path_key(old));
            }
            let profile_file = data_home
                .join("projects")
                .join(&entry.workspace_id)
                .join("profile.json");
            let profile = profiles.read(&entry.workspace_id);
            if let Some(ref prof) = profile
                && prof.status == "active"
            {
                let has_unavail = unavail.is_some();
                add_target(
                    entry.workspace_id.clone(),
                    prof.display_name.clone(),
                    "bot",
                    real_path,
                    unavail,
                    aliases,
                    &paths_with_inactive_bot,
                );
                if has_unavail {
                    paths_with_inactive_bot.insert(path_key(&entry.real_path));
                }
            } else if profile.is_some() || profile_file.exists() {
                for alias in aliases {
                    paths_with_inactive_bot.insert(alias);
                }
                paths_with_inactive_bot.insert(path_key(&entry.real_path));
            }
        }
    }

    if let Some(workspaces) = settings.get("workspaces").and_then(Value::as_array) {
        for ws in workspaces {
            let Some(folder) = ws
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let (real_path, unavail) = check_directory_info(folder);
            let mut aliases = vec![path_key(folder)];
            let rk = path_key(&real_path);
            if !aliases.contains(&rk) {
                aliases.push(rk.clone());
            }
            let registered_id = aliases
                .iter()
                .find_map(|a| registered_paths.get(a).cloned());
            if registered_id.is_none() && aliases.iter().any(|a| historical_paths.contains(a)) {
                continue;
            }
            let classic_id = ws
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if !classic_id.is_empty()
                && registered_id.as_deref() != Some(classic_id)
                && is_valid_workspace_id(classic_id)
                && data_home
                    .join("projects")
                    .join(classic_id)
                    .join("profile.json")
                    .exists()
            {
                continue;
            }
            let id = registered_id
                .or_else(|| (!classic_id.is_empty()).then(|| classic_id.to_owned()))
                .unwrap_or_else(|| format!("workspace:{rk}"));
            let name = ws
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            add_target(
                id,
                name,
                "workspace",
                real_path,
                unavail,
                aliases,
                &paths_with_inactive_bot,
            );
        }
    }

    TargetSnapshot {
        order,
        targets,
        by_path,
    }
}

#[derive(Clone)]
struct ResolvedDestination {
    workspace_id: Option<String>,
    name: String,
    path: Option<String>,
    error: Option<String>,
}

impl ResolvedDestination {
    fn receipt_map(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert(
            "workspaceId".into(),
            self.workspace_id
                .as_ref()
                .map(|s| Value::String(s.clone()))
                .unwrap_or(Value::Null),
        );
        m.insert("name".into(), Value::String(self.name.clone()));
        m.insert(
            "path".into(),
            self.path
                .as_ref()
                .map(|s| Value::String(s.clone()))
                .unwrap_or(Value::Null),
        );
        m
    }
}

fn match_install_target(snapshot: &TargetSnapshot, req: &Value) -> ResolvedDestination {
    let raw_id = req.get("workspaceId");
    let raw_path = req.get("workspacePath");
    let id = raw_id
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let folder = raw_path
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let invalid_id = raw_id.is_some() && !raw_id.is_some_and(Value::is_null) && id.is_none();
    let invalid_path =
        raw_path.is_some() && !raw_path.is_some_and(Value::is_null) && folder.is_none();

    let by_id = id.as_deref().and_then(|k| snapshot.targets.get(k));
    let by_folder = folder.as_deref().and_then(|f| {
        let k1 = path_key(f);
        let k2 = path_key(&check_directory_info(f).0);
        snapshot
            .by_path
            .get(&k1)
            .or_else(|| snapshot.by_path.get(&k2))
            .and_then(|tid| snapshot.targets.get(tid))
    });
    let target = by_id.or(by_folder);

    let error = if invalid_path || invalid_id || (id.is_none() && folder.is_none()) {
        Some("workspace_install_target_required".to_owned())
    } else if target.is_none() || (id.is_some() && by_id.is_none()) {
        Some("workspace_install_target_not_registered".to_owned())
    } else if folder.is_some() && by_folder.map(|t| t.id.as_str()) != target.map(|t| t.id.as_str())
    {
        Some("workspace_install_target_mismatch".to_owned())
    } else {
        target.and_then(|t| t.unavailable_reason.clone())
    };

    if let Some(t) = target {
        ResolvedDestination {
            workspace_id: Some(t.workspace_id.clone()),
            name: t.name.clone(),
            path: Some(t.path.clone()),
            error,
        }
    } else {
        let fallback_name = folder
            .as_deref()
            .and_then(|f| Path::new(f).file_name().and_then(|n| n.to_str()))
            .map(str::to_owned)
            .or_else(|| folder.clone())
            .or_else(|| id.clone())
            .unwrap_or_default();
        ResolvedDestination {
            workspace_id: id,
            name: fallback_name,
            path: folder,
            error,
        }
    }
}

fn recheck_install_target(data_home: &Path, dest: &ResolvedDestination) -> Result<PathBuf, String> {
    let snap = build_install_target_snapshot(data_home, None);
    let req = json!({ "workspaceId": dest.workspace_id });
    let checked = match_install_target(&snap, &req);
    if let Some(err) = checked.error {
        return Err(err);
    }
    let Some(checked_path) = checked.path else {
        return Err("workspace_install_target_missing".into());
    };
    if let Some(ref orig_path) = dest.path
        && path_key(&checked_path) != path_key(orig_path)
    {
        return Err("workspace_install_target_changed".into());
    }
    Ok(PathBuf::from(checked_path))
}

struct PreparedInstallPayload<'a> {
    pkg: &'a PreparedSkillPackage,
    metadata: Map<String, Value>,
    source: Option<String>,
    icon_url: Option<String>,
    meta: Map<String, Value>,
}

fn install_prepared_to_destinations(
    data_home: &Path,
    identity: &Value,
    pkg_result: Result<PreparedInstallPayload<'_>, String>,
    install_error: &str,
) -> Result<Value, RpcError> {
    let scope = if identity.get("scope").and_then(Value::as_str) == Some("workspace") {
        "workspace"
    } else {
        "global"
    };
    let batch = identity.get("targets").is_some();
    if batch {
        let targets_arr = identity.get("targets").and_then(Value::as_array);
        if scope != "workspace" || targets_arr.is_none_or(Vec::is_empty) {
            return Err(RpcError::invalid_params(
                "workspace_install_target_required",
            ));
        }
    }
    let destinations: Vec<ResolvedDestination> = if scope == "workspace" {
        let snap = build_install_target_snapshot(data_home, None);
        let reqs: Vec<Value> = if batch {
            identity["targets"].as_array().cloned().unwrap_or_default()
        } else {
            vec![identity.clone()]
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for req in reqs {
            let resolved = match_install_target(&snap, &req);
            let key = format!(
                "{:?}|{:?}|{:?}",
                resolved.workspace_id, resolved.path, resolved.error
            );
            if seen.insert(key) {
                out.push(resolved);
            }
        }
        out
    } else {
        Vec::new()
    };

    if !batch {
        if let Some(dest) = destinations.first()
            && let Some(ref err) = dest.error
        {
            return Err(RpcError::invalid_params(err.clone()));
        }
        let PreparedInstallPayload {
            pkg,
            metadata,
            source,
            icon_url,
            meta,
        } = pkg_result.map_err(RpcError::invalid_params)?;
        let ws_path = if let Some(dest) = destinations.first() {
            Some(recheck_install_target(data_home, dest).map_err(RpcError::invalid_params)?)
        } else {
            None
        };
        let installed = pkg
            .install_into(
                data_home,
                &SkillInstallOptions {
                    scope: scope.to_owned(),
                    workspace_path: ws_path,
                    source,
                    icon_url,
                    meta: Some(meta),
                },
            )
            .map_err(RpcError::invalid_params)?;
        let skill_id = installed
            .get("skillId")
            .or_else(|| installed.get("id"))
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::internal_error(install_error))?;
        let mut resp = metadata;
        resp.insert("ok".into(), json!(true));
        resp.insert("installedSkillId".into(), json!(skill_id));
        resp.insert("scope".into(), json!(scope));
        return Ok(Value::Object(resp));
    }

    let mut results = Vec::with_capacity(destinations.len());
    let mut first_skill_id: Option<String> = None;
    let mut resp_meta = Map::new();
    if let Ok(ref payload) = pkg_result {
        resp_meta = payload.metadata.clone();
    }

    for dest in &destinations {
        let mut rec = dest.receipt_map();
        if let Some(ref err) = dest.error {
            rec.insert("ok".into(), json!(false));
            rec.insert("error".into(), json!(err));
            results.push(Value::Object(rec));
            continue;
        }
        let Ok(PreparedInstallPayload {
            pkg,
            ref source,
            ref icon_url,
            ref meta,
            ..
        }) = pkg_result
        else {
            let err_msg = pkg_result
                .as_ref()
                .err()
                .cloned()
                .unwrap_or_else(|| install_error.to_owned());
            rec.insert("ok".into(), json!(false));
            rec.insert("error".into(), json!(err_msg));
            results.push(Value::Object(rec));
            continue;
        };
        match recheck_install_target(data_home, dest).and_then(|ws_path| {
            pkg.install_into(
                data_home,
                &SkillInstallOptions {
                    scope: scope.to_owned(),
                    workspace_path: Some(ws_path),
                    source: source.clone(),
                    icon_url: icon_url.clone(),
                    meta: Some(meta.clone()),
                },
            )
        }) {
            Ok(installed) => {
                if let Some(sid) = installed
                    .get("skillId")
                    .or_else(|| installed.get("id"))
                    .and_then(Value::as_str)
                {
                    if first_skill_id.is_none() {
                        first_skill_id = Some(sid.to_owned());
                    }
                    rec.insert("ok".into(), json!(true));
                    rec.insert("skillId".into(), json!(sid));
                } else {
                    rec.insert("ok".into(), json!(false));
                    rec.insert("error".into(), json!(install_error));
                }
            }
            Err(err) => {
                rec.insert("ok".into(), json!(false));
                rec.insert("error".into(), json!(err));
            }
        }
        results.push(Value::Object(rec));
    }
    let succeeded = results
        .iter()
        .filter(|r| r.get("ok") == Some(&Value::Bool(true)))
        .count();
    let failed = results.len().saturating_sub(succeeded);
    resp_meta.insert("ok".into(), json!(failed == 0));
    resp_meta.insert("partial".into(), json!(succeeded > 0 && failed > 0));
    resp_meta.insert("succeededCount".into(), json!(succeeded));
    resp_meta.insert("failedCount".into(), json!(failed));
    resp_meta.insert("results".into(), Value::Array(results));
    if let Some(sid) = first_skill_id {
        resp_meta.insert("installedSkillId".into(), Value::String(sid));
    }
    resp_meta.insert("scope".into(), json!(scope));
    Ok(Value::Object(resp_meta))
}

// ---------------------------------------------------------------------------
// Wave 2A New Skills RPC Handlers (Install Targets, ZIP Upload, 3 Marketplaces)
// ---------------------------------------------------------------------------

pub(crate) async fn handle_install_targets(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let viewing = params
        .get("viewingBotId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let home = ctx.config.data_home.clone();
    tokio::task::spawn_blocking(move || {
        let snap = build_install_target_snapshot(&home, viewing.as_deref());
        let list: Vec<Value> = snap
            .order
            .iter()
            .filter_map(|id| snap.targets.get(id).map(InstallTargetEntry::to_json))
            .collect();
        Value::Array(list)
    })
    .await
    .map_err(|_| RpcError::internal_error("skills.install_targets task failed"))
}

pub(crate) async fn handle_upload_zip(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let zip_b64 = params
        .get("zipBase64")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let zip_path = params
        .get("zipPath")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let scope = params
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("global")
        .to_owned();
    let ws_path = params
        .get("workspacePath")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    let home = ctx.config.data_home.clone();

    tokio::task::spawn_blocking(move || {
        let bytes = if let Some(b64) = zip_b64 {
            BASE64
                .decode(b64.trim())
                .map_err(|_| RpcError::invalid_params("zip_invalid"))?
        } else if let Some(path_str) = zip_path {
            let p = Path::new(&path_str);
            let meta = fs::metadata(p).map_err(|_| RpcError::invalid_params("zip_not_found"))?;
            if !meta.is_file() || meta.len() as usize > skills_marketplace::MAX_ZIP_BYTES {
                return Err(RpcError::invalid_params("zip_size_invalid"));
            }
            fs::read(p).map_err(|_| RpcError::invalid_params("zip_read_failed"))?
        } else {
            return Err(RpcError::invalid_params("zipBase64 or zipPath is required"));
        };
        skills_marketplace::install_skill_from_zip(
            &home,
            &bytes,
            &SkillInstallOptions {
                scope,
                workspace_path: ws_path,
                source: Some("upload".into()),
                icon_url: None,
                meta: None,
            },
        )
        .map_err(RpcError::invalid_params)
    })
    .await
    .map_err(|_| RpcError::internal_error("skills.upload_zip task failed"))?
}

pub(crate) async fn handle_marketplace_list(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let catalog_root = ctx
        .skills_market()
        .resolve_catalog_root(params.get("catalogRoot").and_then(Value::as_str));
    tokio::task::spawn_blocking(move || {
        skills_marketplace::read_builtin_catalog(catalog_root.as_deref())
            .map_err(RpcError::invalid_params)
    })
    .await
    .map_err(|_| RpcError::internal_error("skills.marketplace_list task failed"))?
}

pub(crate) async fn handle_marketplace_detail(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let catalog_id = params
        .get("catalogId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let catalog_root = ctx
        .skills_market()
        .resolve_catalog_root(params.get("catalogRoot").and_then(Value::as_str));
    tokio::task::spawn_blocking(move || {
        skills_marketplace::get_builtin_detail(catalog_root.as_deref(), &catalog_id)
            .map_err(RpcError::invalid_params)
    })
    .await
    .map_err(|_| RpcError::internal_error("skills.marketplace_detail task failed"))?
}

pub(crate) async fn handle_marketplace_install(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let catalog_id = params
        .get("catalogId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let catalog_root = ctx
        .skills_market()
        .resolve_catalog_root(params.get("catalogRoot").and_then(Value::as_str));
    let home = ctx.config.data_home.clone();
    tokio::task::spawn_blocking(move || {
        skills_marketplace::install_builtin_skill(&home, catalog_root.as_deref(), &catalog_id)
            .map_err(RpcError::invalid_params)
    })
    .await
    .map_err(|_| RpcError::internal_error("skills.marketplace_install task failed"))?
}

// ---------------------------------------------------------------------------
// SkillHub Marketplace (6 handlers)
// ---------------------------------------------------------------------------

pub(crate) async fn handle_skillhub_query(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let base_url = skillhub::resolve_base_url(params.get("baseUrl").and_then(Value::as_str));
    let page = skillhub::query_skills(&base_url, &params)
        .await
        .map_err(RpcError::invalid_params)?;
    if let Some(sync) = page.get("sync") {
        ctx.skills_market().set_skillhub_status(sync.clone());
    }
    Ok(page)
}

pub(crate) async fn handle_skillhub_detail(params: Value) -> Result<Value, RpcError> {
    let base_url = skillhub::resolve_base_url(params.get("baseUrl").and_then(Value::as_str));
    let namespace = params
        .get("namespace")
        .and_then(Value::as_str)
        .unwrap_or("");
    let slug = params.get("slug").and_then(Value::as_str).unwrap_or("");
    skillhub::get_skill_detail(&base_url, namespace, slug)
        .await
        .map_err(RpcError::invalid_params)
}

pub(crate) fn handle_skillhub_status(ctx: &ServerContext) -> Result<Value, RpcError> {
    Ok(ctx.skills_market().get_skillhub_status())
}

pub(crate) fn handle_skillhub_sync(ctx: &ServerContext) -> Result<Value, RpcError> {
    Ok(ctx.skills_market().get_skillhub_status())
}

pub(crate) async fn handle_skillhub_categories(params: Value) -> Result<Value, RpcError> {
    let base_url = skillhub::resolve_base_url(params.get("baseUrl").and_then(Value::as_str));
    skillhub::list_categories(&base_url)
        .await
        .map_err(RpcError::invalid_params)
}

pub(crate) async fn handle_skillhub_install(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let base_url = skillhub::resolve_base_url(params.get("baseUrl").and_then(Value::as_str));
    let namespace = params
        .get("namespace")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let slug = params
        .get("slug")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let version = params
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let icon_url = params
        .get("iconUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let verified = skillhub::download_and_verify(&base_url, &namespace, &slug, &version).await;
    let home = ctx.config.data_home.clone();
    let ns_clone = namespace.clone();
    let slug_clone = slug.clone();
    let ver_clone = version.clone();

    let mut receipt = tokio::task::spawn_blocking(move || {
        let prepared = verified.as_ref().map(|(key_id, pkg)| {
            let mut metadata = Map::new();
            metadata.insert("keyId".into(), json!(key_id));
            let mut meta = Map::new();
            meta.insert("source".into(), json!("skillhub"));
            meta.insert("namespace".into(), json!(ns_clone));
            meta.insert("slug".into(), json!(slug_clone));
            meta.insert("version".into(), json!(ver_clone));
            PreparedInstallPayload {
                pkg,
                metadata,
                source: Some("skillhub".to_owned()),
                icon_url,
                meta,
            }
        });
        install_prepared_to_destinations(
            &home,
            &params,
            prepared.map_err(Clone::clone),
            "skillhub_install_failed",
        )
    })
    .await
    .map_err(|_| RpcError::internal_error("skills.skillhub_install task failed"))??;

    if let Some(obj) = receipt.as_object_mut() {
        let installed_id = obj.remove("installedSkillId");
        if let Some(sid) = installed_id {
            obj.insert("skillId".into(), sid);
        }
        obj.insert("source".into(), json!("skillhub"));
        obj.insert("namespace".into(), json!(namespace));
        obj.insert("slug".into(), json!(slug));
        obj.insert("version".into(), json!(version));
    }
    Ok(receipt)
}

// ---------------------------------------------------------------------------
// Qoder Skill Marketplace — ADR 136 Mandatory Preservation (4 handlers)
// ---------------------------------------------------------------------------

pub(crate) async fn handle_qoder_query(params: Value) -> Result<Value, RpcError> {
    let base_url = qoder::resolve_base_url(params.get("baseUrl").and_then(Value::as_str));
    qoder::query_skills(&base_url, &params)
        .await
        .map_err(RpcError::invalid_params)
}

pub(crate) async fn handle_qoder_detail(params: Value) -> Result<Value, RpcError> {
    let base_url = qoder::resolve_base_url(params.get("baseUrl").and_then(Value::as_str));
    let skill_id = params.get("skillId").and_then(Value::as_str).unwrap_or("");
    qoder::get_skill_detail_with_readme(&base_url, skill_id)
        .await
        .map_err(RpcError::invalid_params)
}

pub(crate) async fn handle_qoder_taxonomies(params: Value) -> Result<Value, RpcError> {
    let base_url = qoder::resolve_base_url(params.get("baseUrl").and_then(Value::as_str));
    qoder::list_taxonomies(&base_url)
        .await
        .map_err(RpcError::invalid_params)
}

pub(crate) async fn handle_qoder_install(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let base_url = qoder::resolve_base_url(params.get("baseUrl").and_then(Value::as_str));
    let skill_id = params
        .get("skillId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params("qoder_invalid_skill_id"))?
        .to_owned();
    let icon_url = params
        .get("iconUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let downloaded = qoder::download_and_prepare(&base_url, &skill_id).await;
    let home = ctx.config.data_home.clone();
    let sid_clone = skill_id.clone();

    let mut receipt = tokio::task::spawn_blocking(move || {
        let prepared = downloaded.as_ref().map(|(detail, pkg)| {
            let mut metadata = Map::new();
            metadata.insert("version".into(), detail["version"].clone());
            let mut meta = Map::new();
            meta.insert("marketplace".into(), json!("qoder"));
            meta.insert("skillId".into(), json!(sid_clone));
            meta.insert("version".into(), detail["version"].clone());
            let author = detail
                .get("authorName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| detail.get("author").and_then(Value::as_str))
                .unwrap_or("");
            meta.insert("author".into(), json!(author));
            meta.insert("category".into(), detail["category"].clone());
            meta.insert("installCount".into(), detail["installCount"].clone());
            meta.insert("downloadUrl".into(), detail["downloadUrl"].clone());
            PreparedInstallPayload {
                pkg,
                metadata,
                source: Some("qoder-marketplace".to_owned()),
                icon_url,
                meta,
            }
        });
        install_prepared_to_destinations(
            &home,
            &params,
            prepared.map_err(Clone::clone),
            "qoder_install_failed",
        )
    })
    .await
    .map_err(|_| RpcError::internal_error("skills.qoder_install task failed"))??;

    if let Some(obj) = receipt.as_object_mut() {
        obj.insert("skillId".into(), Value::String(skill_id));
    }
    Ok(receipt)
}
