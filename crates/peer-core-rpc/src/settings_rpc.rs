//! Domain 1 RPC handlers: Settings, Developer Settings, Locale, Bootstrap, Session,
//! Capabilities, Runtime Projection, and Pending Task (ADR 165 Wave 2A).

pub(crate) mod edits;
use crate::{protocol::RpcError, server::ServerContext};
use chrono::Utc;
use peer_project_agent::{ProjectRegistry, is_valid_workspace_id};
use peer_protocol::LocalAccessLevel;
use peer_store::DirectoryLock;
use serde_json::{Map, Value, json};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use uuid::Uuid;

const SETTINGS_SCHEMA_VERSION: i64 = 3;
const SETTINGS_BACKUP_LIMIT: usize = 5;
const PENDING_TASK_VERSION: i64 = 2;
const AVAILABLE_LOCALES: &[&str] = &["zh-CN", "en-US"];
const MEMORY_LEGACY_FILES: &[&str] = &[
    "items.jsonl",
    "episodes.jsonl",
    "candidates.jsonl",
    "snapshots.jsonl",
    "curator-clock.json",
];
const MEMORY_FENCE: &str = "RC.46 memory is archived. Use a supported Peer Agent to access it.\n";

const SECRET_KEY_NAMES: &[&str] = &[
    "apikey",
    "api_key",
    "accesstoken",
    "access_token",
    "refreshtoken",
    "refresh_token",
    "clientsecret",
    "client_secret",
    "secretkey",
    "secret_key",
    "privatekey",
    "private_key",
    "password",
    "secret",
];

/// Portable entries matching `DATA_STORE_ENTRIES` (`scope: 'portable'`).
/// Device-bound files (`auth`, `device-identity.json`, `remote-access*`, `pending-task.json`,
/// `project-runtime`, `usage/input-prediction.jsonl`, caches) are strictly excluded.
#[derive(Clone, Copy)]
struct PortableEntry {
    key: &'static str,
    rel: &'static str,
    is_dir: bool,
}

const PORTABLE_ENTRIES: &[PortableEntry] = &[
    PortableEntry {
        key: "skills",
        rel: "skills",
        is_dir: true,
    },
    PortableEntry {
        key: "permissions",
        rel: "permissions",
        is_dir: true,
    },
    PortableEntry {
        key: "developerSettings",
        rel: "developer-settings.json",
        is_dir: false,
    },
    PortableEntry {
        key: "settings",
        rel: "settings.json",
        is_dir: false,
    },
    PortableEntry {
        key: "conversations",
        rel: "conversations",
        is_dir: true,
    },
    PortableEntry {
        key: "usageRequests",
        rel: "usage/requests.jsonl",
        is_dir: false,
    },
    PortableEntry {
        key: "goalPlans",
        rel: "goal-plans",
        is_dir: true,
    },
    PortableEntry {
        key: "projects",
        rel: "projects",
        is_dir: true,
    },
    PortableEntry {
        key: "userMemory",
        rel: "memory",
        is_dir: true,
    },
];

/// In-memory session state owned by `CoreEngine`.
pub struct SessionState {
    inner: Mutex<SessionInner>,
}

struct SessionInner {
    session_id: Option<String>,
    locale: String,
    access_level: LocalAccessLevel,
    pending_review_count: usize,
    resources_root: Option<PathBuf>,
    workspace_root: Option<PathBuf>,
}

impl SessionState {
    pub fn new(data_home: &Path) -> Self {
        let initial = read_settings_readonly_raw(data_home).unwrap_or_else(|| json!({}));
        let locale = initial
            .get("locale")
            .and_then(Value::as_str)
            .map(normalize_locale)
            .unwrap_or_else(|| {
                std::env::var("LANG")
                    .ok()
                    .as_deref()
                    .map(normalize_locale)
                    .unwrap_or_else(|| "zh-CN".to_owned())
            });
        let access_level = initial
            .get("localAccessLevel")
            .and_then(Value::as_str)
            .map(parse_access_level)
            .unwrap_or(LocalAccessLevel::AskBeforeLocal);
        Self {
            inner: Mutex::new(SessionInner {
                session_id: None,
                locale,
                access_level,
                pending_review_count: 0,
                resources_root: std::env::var("PEER_RESOURCES_ROOT")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .map(PathBuf::from),
                workspace_root: None,
            }),
        }
    }

    pub fn initial_access_level(&self) -> LocalAccessLevel {
        self.inner
            .lock()
            .map(|g| g.access_level)
            .unwrap_or(LocalAccessLevel::AskBeforeLocal)
    }

    pub fn set_access_level(&self, level: LocalAccessLevel) {
        if let Ok(mut g) = self.inner.lock() {
            g.access_level = level;
        }
    }

    pub fn set_locale(&self, locale: &str) -> String {
        let normalized = normalize_locale(locale);
        if let Ok(mut g) = self.inner.lock() {
            g.locale = normalized.clone();
        }
        normalized
    }

    pub fn set_roots(&self, resources_root: Option<PathBuf>, workspace_root: Option<PathBuf>) {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(root) = resources_root {
                g.resources_root = Some(root);
            }
            if let Some(root) = workspace_root {
                g.workspace_root = Some(root);
            }
        }
    }

    fn resolve_session_id(&self, data_home: &Path) -> String {
        if let Ok(g) = self.inner.lock()
            && let Some(ref id) = g.session_id
        {
            return id.clone();
        }
        let device_id = resolve_or_create_device_id(data_home);
        let sid = format!("local-{device_id}");
        if let Ok(mut g) = self.inner.lock() {
            if g.session_id.is_none() {
                g.session_id = Some(sid.clone());
            }
            return g.session_id.clone().unwrap_or(sid);
        }
        sid
    }

    fn snapshot(
        &self,
        data_home: &Path,
        resources_root_override: Option<&Path>,
        workspace_root_override: Option<&Path>,
    ) -> Value {
        let session_id = self.resolve_session_id(data_home);
        let (locale, access_level, pending_review_count, saved_res, saved_ws) = self
            .inner
            .lock()
            .map(|g| {
                (
                    g.locale.clone(),
                    g.access_level,
                    g.pending_review_count,
                    g.resources_root.clone(),
                    g.workspace_root.clone(),
                )
            })
            .unwrap_or_else(|_| {
                (
                    "zh-CN".to_owned(),
                    LocalAccessLevel::AskBeforeLocal,
                    0,
                    None,
                    None,
                )
            });
        let res_root = resources_root_override.map(Path::to_path_buf).or(saved_res);
        let ws_root = workspace_root_override
            .map(Path::to_path_buf)
            .or(saved_ws)
            .or_else(|| res_root.clone())
            .unwrap_or_else(|| data_home.to_path_buf());
        let capabilities = load_capability_manifests(res_root.as_deref());
        let capability_count = capabilities.len();
        let workspace_label = ws_root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("peer-agent")
            .to_owned();
        json!({
            "sessionId": session_id,
            "status": if capability_count > 0 { "local_ready" } else { "cloud_only" },
            "accessLevel": access_level_str(access_level),
            "capabilityCount": capability_count,
            "pendingReviewCount": pending_review_count,
            "locale": locale,
            "workspaceLabel": workspace_label,
        })
    }
}

pub fn normalize_locale(input: &str) -> String {
    let norm = input.trim().replace('_', "-").to_ascii_lowercase();
    if norm.starts_with("zh") {
        "zh-CN".to_owned()
    } else if norm.starts_with("en") {
        "en-US".to_owned()
    } else {
        "zh-CN".to_owned()
    }
}

pub fn parse_access_level(value: &str) -> LocalAccessLevel {
    match value {
        "ask_before_local" => LocalAccessLevel::AskBeforeLocal,
        "session_local" => LocalAccessLevel::SessionLocal,
        "restricted_local" => LocalAccessLevel::RestrictedLocal,
        "full_local" => LocalAccessLevel::FullLocal,
        _ => LocalAccessLevel::AskBeforeLocal,
    }
}

pub fn access_level_str(level: LocalAccessLevel) -> &'static str {
    match level {
        LocalAccessLevel::AskBeforeLocal => "ask_before_local",
        LocalAccessLevel::SessionLocal => "session_local",
        LocalAccessLevel::RestrictedLocal => "restricted_local",
        LocalAccessLevel::FullLocal => "full_local",
    }
}

fn resolve_or_create_device_id(data_home: &Path) -> String {
    let file = data_home.join("device-identity.json");
    if let Ok(raw) = fs::read_to_string(&file)
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
        && let Some(id) = val.get("deviceId").and_then(Value::as_str)
        && !id.trim().is_empty()
    {
        return id.trim().to_owned();
    }
    let device_id = Uuid::new_v4().to_string();
    let _ = fs::create_dir_all(data_home);
    let body = serde_json::to_vec(&json!({ "deviceId": device_id })).unwrap_or_default();
    let _ = atomic_write_private(&file, &body);
    device_id
}

pub(crate) fn atomic_write_private(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = target.with_file_name(format!("{file_name}.{}.tmp", Uuid::new_v4()));
    let write_res = (|| -> std::io::Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

pub(crate) fn settings_path(data_home: &Path) -> PathBuf {
    data_home.join("settings.json")
}

fn acquire_settings_lock(data_home: &Path) -> Result<DirectoryLock, RpcError> {
    fs::create_dir_all(data_home)
        .map_err(|e| RpcError::internal_error(format!("Failed to create data home: {e}")))?;
    DirectoryLock::acquire_settings(data_home, Duration::from_secs(5))
        .map_err(|e| RpcError::internal_error(format!("Failed to lock settings: {e}")))
}

pub(crate) fn write_settings_locked(
    lock: &DirectoryLock,
    settings_file: &Path,
    doc: &Value,
) -> Result<(), RpcError> {
    let mut body = serde_json::to_string_pretty(doc)
        .map_err(|e| RpcError::internal_error(format!("Failed to serialize settings: {e}")))?;
    body.push('\n');
    lock.replace_file(settings_file, body.as_bytes())
        .map_err(|err| RpcError::internal_error(format!("Failed to commit settings: {err}")))
}

fn read_settings_readonly_raw(data_home: &Path) -> Option<Value> {
    let raw = fs::read_to_string(settings_path(data_home)).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.is_object().then_some(val)
}

fn has_valid_memory_fields(doc: &Map<String, Value>) -> bool {
    let Some(mem) = doc.get("memory") else {
        return true;
    };
    let Some(obj) = mem.as_object() else {
        return false;
    };
    for key in ["enabled", "autoCurate", "learnPreferences"] {
        if let Some(v) = obj.get(key)
            && !v.is_boolean()
        {
            return false;
        }
    }
    true
}

fn strip_retired_shortcuts(mut doc: Map<String, Value>) -> Map<String, Value> {
    doc.remove("quickChat");
    doc.remove("quick-chat");
    let remove_shortcuts = if let Some(Value::Object(shortcuts)) = doc.get_mut("shortcuts") {
        let was_non_empty = !shortcuts.is_empty();
        shortcuts.remove("quickChat");
        shortcuts.remove("quick-chat");
        was_non_empty && shortcuts.is_empty()
    } else {
        false
    };
    if remove_shortcuts {
        doc.remove("shortcuts");
    }
    doc
}

fn current_schema_version(doc: &Map<String, Value>) -> i64 {
    doc.get("schemaVersion")
        .and_then(Value::as_i64)
        .filter(|&v| v >= 0)
        .unwrap_or(0)
}

fn reconcile_workspace_identity(
    mut doc: Map<String, Value>,
    data_home: &Path,
    projected: Option<&mut Option<Vec<Value>>>,
) -> (Map<String, Value>, bool) {
    if current_schema_version(&doc) < 2 {
        return (doc, false);
    }
    let registry = ProjectRegistry::new(data_home);
    let mut changed = false;

    if let Some(Value::Array(ws_list)) = doc.get("workspaces").cloned() {
        let specs: Vec<(Option<String>, Option<String>, Option<String>)> = ws_list
            .iter()
            .map(|item| {
                let id = item.get("id").and_then(Value::as_str).map(str::to_owned);
                let path = item.get("path").and_then(Value::as_str).map(str::to_owned);
                let added_at = item
                    .get("addedAt")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                (id, path, added_at)
            })
            .collect();
        let borrowed: Vec<(Option<&str>, Option<&str>, Option<&str>)> = specs
            .iter()
            .map(|(a, b, c)| (a.as_deref(), b.as_deref(), c.as_deref()))
            .collect();
        if let Ok(entries) = registry.sync_workspaces(&borrowed) {
            if let Some(output) = projected {
                *output = Some(
                    ws_list
                        .iter()
                        .zip(&entries)
                        .filter_map(|(raw, entry)| {
                            crate::workspace_rpc::project_workspace_entry(
                                raw,
                                entry.as_ref()?.workspace_id.clone(),
                            )
                        })
                        .collect(),
                );
            }
            let mut ws_changed = false;
            let mut next_ws = Vec::with_capacity(ws_list.len());
            for (ws, maybe_entry) in ws_list.into_iter().zip(entries) {
                if let (Value::Object(mut obj), Some(entry)) = (ws.clone(), maybe_entry) {
                    if obj.get("id").and_then(Value::as_str) != Some(entry.workspace_id.as_str()) {
                        obj.insert("id".into(), Value::String(entry.workspace_id));
                        ws_changed = true;
                    }
                    next_ws.push(Value::Object(obj));
                } else {
                    next_ws.push(ws);
                }
            }
            if ws_changed {
                doc.insert("workspaces".into(), Value::Array(next_ws));
                changed = true;
            }
        }
    }

    if let Some(Value::Object(mut remote)) = doc.get("remoteAccess").cloned()
        && let Some(current) = remote
            .get("workspaceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        && let Ok(projects) = registry.list()
    {
        let known = projects.iter().any(|p| p.workspace_id == current);
        if !known {
            let aliased = projects
                .iter()
                .find(|p| p.remote_alias.as_deref() == Some(current.as_str()));
            let active_entry = doc
                .get("activeWorkspace")
                .and_then(Value::as_str)
                .and_then(|p| registry.find_by_path(p).ok().flatten());
            let listed_ids: Vec<String> = doc
                .get("workspaces")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|w| w.get("id").and_then(Value::as_str).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let active_id = if let Some(a) = aliased {
                Some(a.workspace_id.clone())
            } else if let Some(ae) = active_entry
                && listed_ids.iter().any(|id| id == &ae.workspace_id)
            {
                Some(ae.workspace_id)
            } else {
                listed_ids.into_iter().next()
            };
            if aliased.is_some()
                && let Some(id) = active_id
            {
                remote.insert("workspaceId".into(), Value::String(id));
                doc.insert("remoteAccess".into(), Value::Object(remote));
                changed = true;
            } else if let Some(id) = active_id
                && is_valid_workspace_id(&current)
                && current != id
                && registry
                    .set_remote_alias(&id, Some(&current))
                    .ok()
                    .flatten()
                    .is_some()
            {
                remote.insert("workspaceId".into(), Value::String(id));
                doc.insert("remoteAccess".into(), Value::Object(remote));
                changed = true;
            }
        }
    }

    (doc, changed)
}

fn backup_and_prune_settings(settings_file: &Path, from_version: i64) -> std::io::Result<()> {
    let dir = settings_file.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing parent directory")
    })?;
    let base_name = settings_file
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "missing settings filename",
            )
        })?;
    let stamp = std::env::var("PEER_SETTINGS_MIGRATION_NOW")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .replace(':', "-");
    let backup = dir.join(format!("{base_name}.bak-v{from_version}-{stamp}"));
    fs::copy(settings_file, &backup)?;
    let prefix = format!("{base_name}.bak-v");
    let Ok(rd) = fs::read_dir(dir) else {
        return Ok(());
    };
    let mut backups: Vec<(std::time::SystemTime, String, PathBuf)> = rd
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            if !name.starts_with(&prefix) {
                return None;
            }
            let mtime = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(std::time::UNIX_EPOCH);
            Some((mtime, name, entry.path()))
        })
        .collect();
    backups.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, _, stale) in backups.into_iter().skip(SETTINGS_BACKUP_LIMIT) {
        let _ = fs::remove_file(stale);
    }
    Ok(())
}

fn load_migrated_settings_locked(
    lock: &DirectoryLock,
    data_home: &Path,
    projected: Option<&mut Option<Vec<Value>>>,
) -> Result<Map<String, Value>, RpcError> {
    let file = settings_path(data_home);
    if !file.exists() {
        return Ok(Map::new());
    }
    let raw = match fs::read_to_string(&file) {
        Ok(s) => s,
        Err(_) => return Ok(Map::new()),
    };
    let parsed: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => return Ok(Map::new()),
    };
    let Value::Object(original) = parsed else {
        return Ok(Map::new());
    };
    if !has_valid_memory_fields(&original) {
        return Ok(strip_retired_shortcuts(original));
    }

    let from = current_schema_version(&original);
    if from > SETTINGS_SCHEMA_VERSION {
        return Ok(strip_retired_shortcuts(original));
    }

    let mut next = original.clone();
    let mut version = from;
    let mut applied = Vec::new();

    if version < SETTINGS_SCHEMA_VERSION && backup_and_prune_settings(&file, from).is_err() {
        return Ok(strip_retired_shortcuts(original));
    }

    if version < 1 {
        next.insert("schemaVersion".into(), json!(1));
        version = 1;
        applied.push(1);
    }
    if version < 2 {
        next.insert("schemaVersion".into(), json!(2));
        let (reconciled, _) = reconcile_workspace_identity(next, data_home, None);
        next = reconciled;
        version = 2;
        applied.push(2);
    }
    if version < 3 {
        let mut pa = next
            .get("projectAgent")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let has_workspaces = next
            .get("workspaces")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(Value::is_object));
        pa.insert("shell".into(), json!("bots"));
        if has_workspaces && pa.get("shellIntroDismissed") != Some(&Value::Bool(true)) {
            pa.insert("shellIntroPending".into(), json!(true));
        }
        next.insert("schemaVersion".into(), json!(3));
        next.insert("projectAgent".into(), Value::Object(pa));
        version = 3;
        applied.push(3);
    }

    let mut changed = !applied.is_empty();
    if (2..=SETTINGS_SCHEMA_VERSION).contains(&version) {
        let (reconciled, repaired) = reconcile_workspace_identity(next, data_home, projected);
        next = reconciled;
        changed = changed || repaired;
    }

    if changed {
        let _ = write_settings_locked(lock, &file, &Value::Object(next.clone()));
    }

    Ok(strip_retired_shortcuts(next))
}

/// Migrations can wait for a later read. A busy writer (including an
/// unprovable legacy owner) must not prevent reading the last atomic commit.
fn settings_view(
    home: &Path,
    projected: Option<&mut Option<Vec<Value>>>,
) -> Result<Value, RpcError> {
    if !settings_path(home)
        .try_exists()
        .map_err(|_| RpcError::internal_error("SETTINGS_UNAVAILABLE"))?
    {
        return Ok(json!({}));
    }
    match DirectoryLock::acquire_settings(home, Duration::ZERO) {
        Ok(lock) => load_migrated_settings_locked(&lock, home, projected).map(Value::Object),
        Err(peer_store::StoreError::LockBusy) => {
            let bytes = peer_store::settings_snapshot(home)
                .map_err(|e| RpcError::internal_error(e.code()))?
                .ok_or_else(|| RpcError::internal_error("SETTINGS_UNAVAILABLE"))?;
            let doc = serde_json::from_slice(&bytes)
                .map_err(|_| RpcError::internal_error("INVALID_SETTINGS"))?;
            Ok(Value::Object(strip_retired_shortcuts(doc)))
        }
        Err(error) => Err(RpcError::internal_error(error.code())),
    }
}

pub(crate) fn read_settings(data_home: &Path) -> Result<Value, RpcError> {
    settings_view(data_home, None)
}

/// Build the strict 3-field read-only sync mirror (`appearance`, `locale`, `shortcuts`)
/// required by ADR 165 §2 / §3.3 for `settings:get-sync`.
pub(crate) fn build_sync_mirror(settings: &Value) -> Value {
    let appearance = settings
        .get("appearance")
        .filter(|v| v.is_object() || v.as_str().is_some_and(|s| !s.trim().is_empty()))
        .cloned()
        .unwrap_or(Value::Null);
    let locale = settings
        .get("locale")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("zh-CN");
    let shortcuts = settings
        .get("shortcuts")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    json!({
        "appearance": appearance,
        "locale": locale,
        "shortcuts": shortcuts,
    })
}

fn is_valid_clock(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return false;
    }
    let Ok(hour) = value[0..2].parse::<u8>() else {
        return false;
    };
    let Ok(min) = value[3..5].parse::<u8>() else {
        return false;
    };
    hour <= 23 && min <= 59
}

fn normalize_project_agent_settings(value: &Map<String, Value>) -> Map<String, Value> {
    let concurrency = value
        .get("concurrency")
        .and_then(Value::as_i64)
        .filter(|&c| (1..=8).contains(&c))
        .unwrap_or(4);
    let interactive_results = value.get("interactiveResults") == Some(&Value::Bool(true));
    let proactivity = value
        .get("proactivity")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "quiet" | "low" | "standard" | "high"))
        .unwrap_or("standard");
    let communication_style = value
        .get("communicationStyle")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "natural" | "concise" | "detailed" | "technical"))
        .unwrap_or("natural");
    let hours = value
        .get("quietHours")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let qh_enabled = hours.get("enabled") == Some(&Value::Bool(true));
    let qh_start = hours
        .get("start")
        .and_then(Value::as_str)
        .filter(|s| is_valid_clock(s))
        .unwrap_or("22:00");
    let qh_end = hours
        .get("end")
        .and_then(Value::as_str)
        .filter(|s| is_valid_clock(s))
        .unwrap_or("08:00");
    let digest_time = value
        .get("digestTime")
        .and_then(Value::as_str)
        .filter(|s| is_valid_clock(s))
        .unwrap_or("09:00");
    let shell = if value.get("shell").and_then(Value::as_str) == Some("classic") {
        "classic"
    } else {
        "bots"
    };
    let shell_intro_pending = value.get("shellIntroPending") == Some(&Value::Bool(true));
    let shell_intro_dismissed = value.get("shellIntroDismissed") == Some(&Value::Bool(true));

    let mut out = Map::new();
    out.insert("concurrency".into(), json!(concurrency));
    out.insert("interactiveResults".into(), json!(interactive_results));
    out.insert("proactivity".into(), json!(proactivity));
    out.insert("communicationStyle".into(), json!(communication_style));
    out.insert(
        "quietHours".into(),
        json!({
            "enabled": qh_enabled,
            "start": qh_start,
            "end": qh_end,
        }),
    );
    out.insert("digestTime".into(), json!(digest_time));
    out.insert("shell".into(), json!(shell));
    out.insert("shellIntroPending".into(), json!(shell_intro_pending));
    out.insert("shellIntroDismissed".into(), json!(shell_intro_dismissed));
    out
}

fn validate_and_normalize_input_prediction(value: &Value) -> Result<Value, RpcError> {
    let Some(obj) = value.as_object() else {
        return Err(RpcError::invalid_params(
            "INVALID_INPUT_PREDICTION_SETTINGS",
        ));
    };
    let schema_ok = obj.get("schemaVersion").and_then(Value::as_i64) == Some(1);
    let enabled = obj.get("enabled").and_then(Value::as_bool);
    let continuation = obj.get("continuationEnabled").and_then(Value::as_bool);
    let disabled = obj.get("disabledWorkspaceIds").and_then(Value::as_array);
    let req_limit = obj
        .get("dailyRequestLimit")
        .and_then(Value::as_i64)
        .filter(|&n| n >= 0);
    let tok_limit = obj
        .get("dailyTokenLimit")
        .and_then(Value::as_i64)
        .filter(|&n| n >= 0);

    let (Some(enabled), Some(continuation), Some(disabled), Some(req_limit), Some(tok_limit)) =
        (enabled, continuation, disabled, req_limit, tok_limit)
    else {
        return Err(RpcError::invalid_params(
            "INVALID_INPUT_PREDICTION_SETTINGS",
        ));
    };
    if !schema_ok {
        return Err(RpcError::invalid_params(
            "INVALID_INPUT_PREDICTION_SETTINGS",
        ));
    }
    let mut seen = HashSet::new();
    let mut deduped = Vec::new();
    for item in disabled {
        let Some(id) = item.as_str() else {
            return Err(RpcError::invalid_params(
                "INVALID_INPUT_PREDICTION_SETTINGS",
            ));
        };
        if id.is_empty() || id.len() > 200 {
            return Err(RpcError::invalid_params(
                "INVALID_INPUT_PREDICTION_SETTINGS",
            ));
        }
        if seen.insert(id.to_owned()) {
            deduped.push(Value::String(id.to_owned()));
        }
    }
    Ok(json!({
        "schemaVersion": 1,
        "enabled": enabled,
        "continuationEnabled": enabled && continuation,
        "disabledWorkspaceIds": deduped,
        "dailyRequestLimit": req_limit,
        "dailyTokenLimit": tok_limit,
    }))
}

/// Shallow-merge `partial` into `settings.json` under directory lock, preserving all unknown keys,
/// enforcing memory/inputPrediction/projectAgent invariants, and returning the merged settings.
pub(crate) fn merge_settings_raw(
    data_home: &Path,
    partial: Map<String, Value>,
) -> Result<(Map<String, Value>, Value), RpcError> {
    let lock = acquire_settings_lock(data_home)?;
    let file = settings_path(data_home);
    if file.exists() {
        let raw = fs::read_to_string(&file)
            .map_err(|e| RpcError::internal_error(format!("Failed to read settings: {e}")))?;
        let parsed: Value = serde_json::from_str(&raw)
            .map_err(|_| RpcError::invalid_request("invalid_memory_settings"))?;
        let Some(obj) = parsed.as_object() else {
            return Err(RpcError::invalid_request("invalid_memory_settings"));
        };
        if !has_valid_memory_fields(obj) {
            return Err(RpcError::invalid_request("invalid_memory_settings"));
        }
    }

    let before = load_migrated_settings_locked(&lock, data_home, None)?;
    let mut update = strip_retired_shortcuts(partial);
    update.remove("memory");

    for bool_key in ["onboardingCompleted", "syncRuntimeQuotas"] {
        if let Some(val) = update.get(bool_key)
            && !val.is_boolean()
        {
            return Err(RpcError::invalid_params(format!("INVALID_{bool_key}")));
        }
    }

    if let Some(ip_val) = update.get("inputPrediction").cloned() {
        let normalized = validate_and_normalize_input_prediction(&ip_val)?;
        update.insert("inputPrediction".into(), normalized);
    }

    if let Some(Value::Object(pa_partial)) = update.get("projectAgent").cloned() {
        let current_pa = before
            .get("projectAgent")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut combined = current_pa.clone();
        for (k, v) in &pa_partial {
            combined.insert(k.clone(), v.clone());
        }
        if let Some(Value::Object(req_qh)) = pa_partial.get("quietHours") {
            let mut merged_qh = current_pa
                .get("quietHours")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for (k, v) in req_qh {
                merged_qh.insert(k.clone(), v.clone());
            }
            combined.insert("quietHours".into(), Value::Object(merged_qh));
        }
        let normalized_pa = normalize_project_agent_settings(&combined);
        for (k, v) in normalized_pa {
            combined.insert(k, v);
        }
        update.insert("projectAgent".into(), Value::Object(combined));
    }

    if let Some(Value::Object(mut routing)) = update.get("modelRouting").cloned()
        && let Some(Value::Object(roles)) = routing.get("roles").cloned()
    {
        let filtered: Map<String, Value> =
            roles.into_iter().filter(|(_, v)| !v.is_null()).collect();
        routing.insert("roles".into(), Value::Object(filtered));
        update.insert("modelRouting".into(), Value::Object(routing));
    }

    if let Some(access_val) = update.get("localAccessLevel") {
        let resolved = access_val
            .as_str()
            .map(parse_access_level)
            .unwrap_or(LocalAccessLevel::AskBeforeLocal);
        update.insert(
            "localAccessLevel".into(),
            Value::String(access_level_str(resolved).to_owned()),
        );
    }

    let mut merged = before;
    for (k, v) in &update {
        merged.insert(k.clone(), v.clone());
    }
    let next = Value::Object(merged);
    write_settings_locked(&lock, &file, &next)?;
    Ok((update, next))
}

pub(crate) async fn broadcast_settings_changed(
    ctx: &ServerContext,
    partial: Map<String, Value>,
    settings: &Value,
) {
    let mirror = build_sync_mirror(settings);
    let (Some(settings), Some(partial), Some(mirror)) = (
        crate::server::event_record(settings.clone()),
        crate::server::event_record(Value::Object(partial)),
        crate::server::event_record(mirror),
    ) else {
        return;
    };
    let _ = ctx
        .peer
        .emit::<peer_contract::registry::SettingsChangedSpec>(
            peer_contract::events::SettingsChanged {
                settings,
                partial,
                mirror: Some(mirror),
            },
        )
        .await;
}

/// Apply update, synchronize live session/access state, and broadcast `settings.changed`.
pub(crate) async fn update_settings_and_notify(
    ctx: &ServerContext,
    partial: Map<String, Value>,
) -> Result<Value, RpcError> {
    let home = ctx.config.data_home.clone();
    let (applied, next) = tokio::task::spawn_blocking(move || merge_settings_raw(&home, partial))
        .await
        .map_err(|_| RpcError::internal_error("settings update task failed"))??;

    if let Some(level_str) = applied.get("localAccessLevel").and_then(Value::as_str) {
        let level = parse_access_level(level_str);
        let _ = ctx.access.set(level);
        ctx.session().set_access_level(level);
    }
    if let Some(locale_str) = applied.get("locale").and_then(Value::as_str) {
        ctx.session().set_locale(locale_str);
    }
    broadcast_settings_changed(ctx, applied, &next).await;
    Ok(next)
}

// ---------------------------------------------------------------------------
// Capabilities loader
// ---------------------------------------------------------------------------

pub(crate) fn load_capability_manifests(resources_root: Option<&Path>) -> Vec<Value> {
    let Some(root) = resources_root else {
        return Vec::new();
    };
    let dir = root.join("capabilities");
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<String> = rd
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            name.ends_with(".json").then_some(name)
        })
        .collect();
    files.sort();
    let mut out = Vec::with_capacity(files.len());
    for name in files {
        let path = dir.join(&name);
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        obj.insert(
            "manifestPath".into(),
            Value::String(path.to_string_lossy().into_owned()),
        );
        out.push(Value::Object(obj));
    }
    out
}

// ---------------------------------------------------------------------------
// Export / Import (portable entries only, zero secret leakage, symlink-safe)
// ---------------------------------------------------------------------------

fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    SECRET_KEY_NAMES.iter().any(|s| lower == *s)
        || lower.ends_with("apikey")
        || lower.ends_with("api_key")
        || lower.ends_with("secret")
        || lower.ends_with("token")
        || lower.ends_with("password")
}

fn redact_secrets_in_value(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let cleaned = map
                .into_iter()
                .filter(|(k, _)| !is_secret_key(k))
                .map(|(k, v)| (k, redact_secrets_in_value(v)))
                .collect();
            Value::Object(cleaned)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(redact_secrets_in_value).collect()),
        other => other,
    }
}

fn is_managed_memory_readonly(root: &Path) -> bool {
    let marker = root.join("project-runtime").join("memory-format.json");
    let Ok(meta) = fs::symlink_metadata(&marker) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return true;
    }
    // Check memory legacy drift if published; either way any presence of memory-format.json
    // means managed memory is active (not legacy).
    let _ = (MEMORY_LEGACY_FILES, MEMORY_FENCE);
    true
}

fn copy_portable_dir(
    src_root: &Path,
    src_cur: &Path,
    dst_cur: &Path,
    entry_rel: &str,
    managed_memory: bool,
) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(src_cur)?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if meta.is_file() {
        if let Some(parent) = dst_cur.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(src_cur, dst_cur)?;
        return Ok(());
    }
    if !meta.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst_cur)?;
    for item in fs::read_dir(src_cur)? {
        let item = item?;
        let path = item.path();
        let file_meta = fs::symlink_metadata(&path)?;
        if file_meta.file_type().is_symlink() {
            continue;
        }
        let rel = path.strip_prefix(src_root).unwrap_or(&path);
        let parts: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if entry_rel == "memory" || entry_rel == "projects" {
            if parts.iter().any(|p| p.eq_ignore_ascii_case("_legacy")) {
                continue;
            }
            if parts.iter().any(|p| p == ".peer-migrated-v16") {
                continue;
            }
            if managed_memory && entry_rel == "memory" {
                continue;
            }
            if managed_memory
                && entry_rel == "projects"
                && parts
                    .get(1)
                    .is_some_and(|p| p.eq_ignore_ascii_case("memory"))
            {
                continue;
            }
        }
        let target = dst_cur.join(item.file_name());
        if file_meta.is_dir() {
            copy_portable_dir(src_root, &path, &target, entry_rel, managed_memory)?;
        } else if file_meta.is_file() {
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

fn export_portable_bundle(data_home: &Path, target_dir: &Path) -> Result<Value, RpcError> {
    if let Ok(meta) = fs::symlink_metadata(target_dir)
        && meta.file_type().is_symlink()
    {
        return Err(RpcError::invalid_params(
            "Target directory must not be a symlink",
        ));
    }
    fs::create_dir_all(target_dir)
        .map_err(|e| RpcError::internal_error(format!("Failed to create target directory: {e}")))?;
    let managed_memory = is_managed_memory_readonly(data_home);
    let mut exported = Vec::new();
    for entry in PORTABLE_ENTRIES {
        if managed_memory && entry.key == "userMemory" {
            continue;
        }
        let src = data_home.join(entry.rel);
        let Ok(meta) = fs::symlink_metadata(&src) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let dst = target_dir.join(entry.rel);
        if entry.key == "settings" {
            // Export sanitized copy of settings.json with any secret-like keys stripped.
            if let Ok(raw) = fs::read_to_string(&src)
                && let Ok(val) = serde_json::from_str::<Value>(&raw)
                && val.is_object()
            {
                let sanitized = redact_secrets_in_value(val);
                let mut body = serde_json::to_string_pretty(&sanitized).unwrap_or_default();
                body.push('\n');
                if atomic_write_private(&dst, body.as_bytes()).is_ok() {
                    exported.push(entry.key);
                }
            }
            continue;
        }
        let copy_ok = if entry.is_dir {
            copy_portable_dir(&src, &src, &dst, entry.rel, managed_memory).is_ok()
        } else {
            dst.parent()
                .map_or(Ok(()), fs::create_dir_all)
                .and_then(|_| fs::copy(&src, &dst).map(|_| ()))
                .is_ok()
        };
        if copy_ok {
            exported.push(entry.key);
        }
    }
    Ok(json!({
        "canceled": false,
        "exported": exported,
        "targetDir": target_dir.to_string_lossy(),
    }))
}

fn import_portable_bundle(data_home: &Path, source_dir: &Path) -> Result<Value, RpcError> {
    let meta = fs::symlink_metadata(source_dir)
        .map_err(|_| RpcError::invalid_params("Source directory does not exist"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(RpcError::invalid_params(
            "Source path must be a real directory",
        ));
    }

    // Strict pre-validation before modifying data_home.
    let src_settings = source_dir.join("settings.json");
    if src_settings.exists() {
        let s_meta = fs::symlink_metadata(&src_settings)
            .map_err(|_| RpcError::invalid_params("Unreadable settings.json in import bundle"))?;
        if s_meta.file_type().is_symlink() || !s_meta.is_file() {
            return Err(RpcError::invalid_params(
                "settings.json in import bundle must be a regular file",
            ));
        }
        let raw = fs::read_to_string(&src_settings)
            .map_err(|_| RpcError::invalid_params("Invalid settings.json in import bundle"))?;
        let parsed: Value = serde_json::from_str(&raw)
            .map_err(|_| RpcError::invalid_params("Invalid JSON in import settings.json"))?;
        let Some(obj) = parsed.as_object() else {
            return Err(RpcError::invalid_params(
                "settings.json in import bundle must be an object",
            ));
        };
        if !has_valid_memory_fields(obj) {
            return Err(RpcError::invalid_params("invalid_memory_settings"));
        }
    }

    let src_registry = source_dir.join("projects").join("registry.json");
    if src_registry.exists() {
        let reg = ProjectRegistry::from_file(&src_registry);
        reg.diagnostic_snapshot().map_err(|e| {
            RpcError::invalid_params(format!("Invalid import registry: {}", e.code))
        })?;
    }

    // Mark imported bot access provenance if projects exist and no local bot-access.sqlite yet.
    if source_dir.join("projects").exists()
        && !data_home
            .join("project-runtime")
            .join("bot-access.sqlite")
            .exists()
    {
        let runtime_dir = data_home.join("project-runtime");
        fs::create_dir_all(&runtime_dir)
            .map_err(|e| RpcError::internal_error(format!("Failed to prepare runtime dir: {e}")))?;
        let marker = json!({
            "schemaVersion": 1,
            "importedAt": Utc::now().to_rfc3339(),
        });
        let body = serde_json::to_vec(&marker).unwrap_or_default();
        let _ = atomic_write_private(&runtime_dir.join("bot-access-imported.json"), &body);
    }

    let managed_memory = is_managed_memory_readonly(data_home)
        || is_managed_memory_readonly(source_dir)
        || source_dir.join("memory-compat-report.json").exists();

    let mut imported = Vec::new();
    for entry in PORTABLE_ENTRIES {
        if managed_memory && entry.key == "userMemory" {
            continue;
        }
        let src = source_dir.join(entry.rel);
        let Ok(entry_meta) = fs::symlink_metadata(&src) else {
            continue;
        };
        if entry_meta.file_type().is_symlink() {
            continue;
        }
        let dst = data_home.join(entry.rel);
        if entry.key == "settings" {
            let lock = acquire_settings_lock(data_home)?;
            let raw = fs::read_to_string(&src).map_err(|e| {
                RpcError::internal_error(format!("Failed to read import settings: {e}"))
            })?;
            let parsed: Value = serde_json::from_str(&raw)
                .map_err(|_| RpcError::invalid_params("Invalid JSON in import settings.json"))?;
            let Value::Object(obj) = parsed else {
                return Err(RpcError::invalid_params("Invalid import settings object"));
            };
            let cleaned = Value::Object(strip_retired_shortcuts(obj));
            write_settings_locked(&lock, &dst, &cleaned)?;
            imported.push(entry.key);
            continue;
        }
        let copy_ok = if entry.is_dir {
            copy_portable_dir(&src, &src, &dst, entry.rel, managed_memory).is_ok()
        } else {
            dst.parent()
                .map_or(Ok(()), fs::create_dir_all)
                .and_then(|_| fs::copy(&src, &dst).map(|_| ()))
                .is_ok()
        };
        if copy_ok {
            imported.push(entry.key);
        }
    }

    Ok(json!({
        "canceled": false,
        "imported": imported,
    }))
}

// ---------------------------------------------------------------------------
// Pending task store (v2 schema, atomic write, workspace match check)
// ---------------------------------------------------------------------------

fn pending_task_path(data_home: &Path) -> PathBuf {
    data_home.join("pending-task.json")
}

fn write_pending_task(data_home: &Path, task: Value) -> Result<Value, RpcError> {
    if !task.is_object() {
        return Err(RpcError::invalid_params(
            "task must be a non-null JSON object",
        ));
    }
    let file = pending_task_path(data_home);
    let payload = json!({
        "version": PENDING_TASK_VERSION,
        "createdAt": Utc::now().to_rfc3339(),
        "task": task,
    });
    let mut body = serde_json::to_string_pretty(&payload)
        .map_err(|e| RpcError::internal_error(format!("Failed to serialize pending task: {e}")))?;
    body.push('\n');
    atomic_write_private(&file, body.as_bytes())
        .map_err(|e| RpcError::internal_error(format!("Failed to write pending task: {e}")))?;
    Ok(json!({
        "ok": true,
        "path": file.to_string_lossy(),
    }))
}

fn read_pending_task(
    data_home: &Path,
    clear_on_read: bool,
    workspace_filter: Option<&str>,
) -> Value {
    let file = pending_task_path(data_home);
    if !file.exists() {
        return Value::Null;
    }
    let raw = match fs::read_to_string(&file) {
        Ok(s) => s,
        Err(_) => {
            let _ = fs::remove_file(&file);
            return Value::Null;
        }
    };
    let parsed: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => {
            let _ = fs::remove_file(&file);
            return Value::Null;
        }
    };
    let version_ok = parsed.get("version").and_then(Value::as_i64) == Some(PENDING_TASK_VERSION);
    let task = parsed.get("task").filter(|v| v.is_object()).cloned();
    if !version_ok || task.is_none() {
        let _ = fs::remove_file(&file);
        return Value::Null;
    }
    let task = task.unwrap();
    if let Some(expected_ws) = workspace_filter.filter(|s| !s.is_empty())
        && let Some(record_ws) = task
            .get("workspace")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        && record_ws != expected_ws
    {
        let _ = fs::remove_file(&file);
        return Value::Null;
    }
    if clear_on_read {
        let _ = fs::remove_file(&file);
    }
    task
}

// ---------------------------------------------------------------------------
// Public RPC Handlers
// ---------------------------------------------------------------------------

pub(crate) async fn startup_settings(ctx: &ServerContext) -> Result<Value, RpcError> {
    let home = ctx.config.data_home.clone();
    tokio::task::spawn_blocking(move || {
        let mut projected = None;
        let settings = settings_view(&home, Some(&mut projected))?;
        let workspaces = match projected {
            Some(workspaces) => workspaces,
            None => crate::workspace_rpc::configured_workspaces(&home, &settings)?,
        };
        Ok(json!({"settings":settings,"configuredWorkspaces":workspaces}))
    })
    .await
    .map_err(|_| RpcError::internal_error("settings read task failed"))?
}

pub(crate) async fn handle_settings_get(ctx: &ServerContext) -> Result<Value, RpcError> {
    let home = ctx.config.data_home.clone();
    tokio::task::spawn_blocking(move || read_settings(&home))
        .await
        .map_err(|_| RpcError::internal_error("settings read task failed"))?
}

pub(crate) async fn handle_settings_update(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let partial = if let Some(obj) = params.get("partial").and_then(Value::as_object) {
        obj.clone()
    } else if let Some(obj) = params.as_object() {
        obj.clone()
    } else {
        return handle_settings_get(ctx).await;
    };
    if ["appearance", "git", "shortcuts", "modelRouting"]
        .iter()
        .any(|k| partial.contains_key(*k))
    {
        return Err(RpcError::invalid_request("CONDITIONAL_EDIT_REQUIRED"));
    }
    let system_instructions_changed = partial.contains_key("systemInstructions");
    let updated = update_settings_and_notify(ctx, partial).await?;
    if system_instructions_changed {
        record_instructions(ctx, &updated);
    }
    Ok(updated)
}
fn record_instructions(ctx: &ServerContext, updated: &Value) {
    let _ = crate::diagnostics_rpc::record_prompt_snapshot(
        &ctx.config.data_home,
        crate::diagnostics_rpc::PromptRecordInput {
            conversation_id: None,
            stream_id: None,
            workspace_path: updated["activeWorkspace"].as_str().map(str::to_owned),
            provider: None,
            provider_id: None,
            model: None,
            mode: Some("chat".to_owned()),
            effort: None,
            baseline_reason: Some("instruction_change".to_owned()),
            context_epoch_id: None,
            rendered_text: updated["systemInstructions"].as_str().map(str::to_owned),
            section_refs: vec!["instruction_change".to_owned()],
            context_payload: None,
        },
    );
}

pub(crate) async fn handle_settings_export(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let target = params
        .get("targetDirectory")
        .or_else(|| params.get("targetDir"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(target) = target else {
        return Ok(json!({ "canceled": true, "exported": [] }));
    };
    let home = ctx.config.data_home.clone();
    let target_path = PathBuf::from(target);
    tokio::task::spawn_blocking(move || export_portable_bundle(&home, &target_path))
        .await
        .map_err(|_| RpcError::internal_error("settings export task failed"))?
}

pub(crate) async fn handle_settings_import(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let source = params
        .get("sourceDirectory")
        .or_else(|| params.get("sourceDir"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(source) = source else {
        return Ok(json!({ "canceled": true, "imported": [] }));
    };
    let home = ctx.config.data_home.clone();
    let source_path = PathBuf::from(source);
    let outcome = tokio::task::spawn_blocking(move || import_portable_bundle(&home, &source_path))
        .await
        .map_err(|_| RpcError::internal_error("settings import task failed"))??;

    // Reload settings & sync runtime session + notify all connected clients.
    if let Ok(next) = handle_settings_get(ctx).await {
        if let Some(level_str) = next.get("localAccessLevel").and_then(Value::as_str) {
            let level = parse_access_level(level_str);
            let _ = ctx.access.set(level);
            ctx.session().set_access_level(level);
        }
        if let Some(locale_str) = next.get("locale").and_then(Value::as_str) {
            ctx.session().set_locale(locale_str);
        }
        broadcast_settings_changed(ctx, Map::new(), &next).await;
        if let Some(rows) = crate::server::event_record(
            next.get("workspaces")
                .cloned()
                .unwrap_or_else(|| Value::Array(vec![])),
        ) {
            let _ = ctx
                .peer
                .emit::<peer_contract::registry::WorkspacesChangedSpec>(
                    peer_contract::events::WorkspacesChanged {
                        workspaces: rows,
                        active_workspace: next["activeWorkspace"].as_str().map(str::to_owned),
                    },
                )
                .await;
        }
    }

    Ok(outcome)
}

pub(crate) async fn handle_developer_settings_get(ctx: &ServerContext) -> Result<Value, RpcError> {
    let settings = handle_settings_get(ctx).await?;
    Ok(settings
        .get("developer")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({})))
}

pub(crate) async fn handle_developer_settings_update(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let partial_dev = params
        .get("partial")
        .and_then(Value::as_object)
        .or_else(|| params.as_object())
        .cloned()
        .unwrap_or_default();
    let current = handle_developer_settings_get(ctx).await?;
    let mut merged = current.as_object().cloned().unwrap_or_default();
    for (k, v) in partial_dev {
        merged.insert(k, v);
    }
    let next_dev = Value::Object(merged);
    let mut update = Map::new();
    update.insert("developer".into(), next_dev.clone());
    let _ = update_settings_and_notify(ctx, update).await?;
    Ok(next_dev)
}

pub(crate) async fn handle_developer_settings_reset(
    ctx: &ServerContext,
) -> Result<Value, RpcError> {
    let mut update = Map::new();
    update.insert("developer".into(), json!({}));
    let _ = update_settings_and_notify(ctx, update).await?;
    Ok(json!({}))
}

pub(crate) fn handle_developer_settings_diagnostics(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let daemon_status = ctx.daemon_status_value()?;
    let mut diag = json!({
        "dataHome": ctx.config.data_home.to_string_lossy(),
        "serverVersion": ctx.config.version,
        "classicCore": {
            "enabled": true,
            "daemonEnabled": daemon_status["daemon"],
            "active": true,
            "projectBotHostActive": daemon_status["projectBotHostEnabled"],
            "engine": "rust",
            "transport": daemon_status["transport"],
            "endpoint": daemon_status["endpoint"],
            "status": daemon_status,
        },
    });
    if let Some(host_obj) = params.as_object()
        && let Some(diag_obj) = diag.as_object_mut()
    {
        for key in [
            "isDev",
            "isPackaged",
            "resourcesRoot",
            "workspaceRoot",
            "loadedEnvKeys",
        ] {
            if let Some(v) = host_obj.get(key) {
                diag_obj.insert(key.into(), v.clone());
            }
        }
    }
    Ok(diag)
}

pub(crate) async fn handle_locale_set(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let raw_locale = params
        .get("locale")
        .and_then(Value::as_str)
        .or_else(|| params.as_str())
        .unwrap_or("zh-CN");
    let normalized = ctx.session().set_locale(raw_locale);
    let mut update = Map::new();
    update.insert("locale".into(), Value::String(normalized));
    let _ = update_settings_and_notify(ctx, update).await?;
    let res_root = params
        .get("resourcesRoot")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let ws_root = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    Ok(ctx.session().snapshot(
        &ctx.config.data_home,
        res_root.as_deref(),
        ws_root.as_deref(),
    ))
}

pub(crate) fn handle_session_get(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let res_root = params
        .get("resourcesRoot")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let ws_root = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    if res_root.is_some() || ws_root.is_some() {
        ctx.session().set_roots(res_root.clone(), ws_root.clone());
    }
    Ok(ctx.session().snapshot(
        &ctx.config.data_home,
        res_root.as_deref(),
        ws_root.as_deref(),
    ))
}

pub(crate) fn handle_capabilities_list(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let res_root = params
        .get("resourcesRoot")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    if let Some(ref root) = res_root {
        ctx.session().set_roots(Some(root.clone()), None);
    }
    let effective = res_root.or_else(|| {
        ctx.session()
            .inner
            .lock()
            .ok()
            .and_then(|g| g.resources_root.clone())
    });
    Ok(Value::Array(load_capability_manifests(
        effective.as_deref(),
    )))
}

pub(crate) fn handle_runtime_projection_get(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let res_root = params
        .get("resourcesRoot")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let ws_root = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    if res_root.is_some() || ws_root.is_some() {
        ctx.session().set_roots(res_root.clone(), ws_root.clone());
    }
    let session = ctx.session().snapshot(
        &ctx.config.data_home,
        res_root.as_deref(),
        ws_root.as_deref(),
    );
    let effective = res_root.or_else(|| {
        ctx.session()
            .inner
            .lock()
            .ok()
            .and_then(|g| g.resources_root.clone())
    });
    let capabilities = load_capability_manifests(effective.as_deref());
    let skills = crate::classic_skills::handle_list(ctx, json!({}))
        .unwrap_or_else(|_| Value::Array(Vec::new()));
    Ok(json!({
        "projectionId": session["sessionId"],
        "sessionId": session["sessionId"],
        "accessLevel": session["accessLevel"],
        "capabilities": capabilities,
        "skills": skills,
        "createdAt": Utc::now().to_rfc3339(),
    }))
}

pub(crate) async fn handle_core_bootstrap(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let res_root = params
        .get("resourcesRoot")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let ws_root = params
        .get("workspaceRoot")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    if res_root.is_some() || ws_root.is_some() {
        ctx.session().set_roots(res_root.clone(), ws_root.clone());
    }
    let settings = handle_settings_get(ctx).await?;
    let session = ctx.session().snapshot(
        &ctx.config.data_home,
        res_root.as_deref(),
        ws_root.as_deref(),
    );
    let effective = res_root.or_else(|| {
        ctx.session()
            .inner
            .lock()
            .ok()
            .and_then(|g| g.resources_root.clone())
    });
    let capabilities = load_capability_manifests(effective.as_deref());
    let llm_providers =
        crate::classic_llm::handle_providers_list(ctx).unwrap_or_else(|_| Value::Array(Vec::new()));
    let workspaces = settings
        .get("workspaces")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let mirror = build_sync_mirror(&settings);
    Ok(json!({
        "session": session,
        "capabilities": capabilities,
        "projects": [],
        "activeProjectId": "workspace-root",
        "availableLocales": AVAILABLE_LOCALES,
        "llmProviders": llm_providers,
        "settings": settings,
        "settingsMirror": mirror,
        "workspaces": workspaces,
    }))
}

pub(crate) async fn handle_pending_task_write(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let mut task = if let Some(inner) = params.get("task").filter(|v| v.is_object()) {
        inner.clone()
    } else if params.is_object() {
        params.clone()
    } else {
        return Err(RpcError::invalid_params("task must be an object"));
    };
    if let Some(ws) = params
        .get("workspaceRoot")
        .or_else(|| params.get("workspace"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        && let Some(obj) = task.as_object_mut()
    {
        obj.insert("workspace".into(), Value::String(ws.to_owned()));
        obj.remove("workspaceRoot");
    }
    let home = ctx.config.data_home.clone();
    tokio::task::spawn_blocking(move || write_pending_task(&home, task))
        .await
        .map_err(|_| RpcError::internal_error("pending task write failed"))?
}

pub(crate) async fn handle_pending_task_consume(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let ws = params
        .get("workspaceRoot")
        .or_else(|| params.get("workspace"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let home = ctx.config.data_home.clone();
    tokio::task::spawn_blocking(move || read_pending_task(&home, true, ws.as_deref()))
        .await
        .map_err(|_| RpcError::internal_error("pending task consume failed"))
}

pub(crate) async fn handle_pending_task_peek(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let ws = params
        .get("workspaceRoot")
        .or_else(|| params.get("workspace"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let home = ctx.config.data_home.clone();
    tokio::task::spawn_blocking(move || read_pending_task(&home, false, ws.as_deref()))
        .await
        .map_err(|_| RpcError::internal_error("pending task peek failed"))
}

pub(crate) async fn handle_pending_task_clear(ctx: &ServerContext) -> Result<Value, RpcError> {
    let home = ctx.config.data_home.clone();
    tokio::task::spawn_blocking(move || {
        let _ = fs::remove_file(pending_task_path(&home));
        Value::Bool(true)
    })
    .await
    .map_err(|_| RpcError::internal_error("pending task clear failed"))
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    #[test]
    fn busy_settings_reads_preserve_legacy_state_and_defer_migration() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let file = settings_path(home);
        let lock = home.join("settings.json.lock");
        let original = br#"{"locale":"zh-CN","future":[1,null],"shortcuts":{"quickChat":"x"}}"#;
        fs::write(&file, original).unwrap();
        fs::create_dir(&lock).unwrap();
        for view in [read_settings(home), settings_view(home, Some(&mut None))] {
            let v = view.unwrap();
            assert_eq!(v, json!({"locale":"zh-CN","future":[1,null]}));
        }
        assert_eq!(fs::read(&file).unwrap(), original);
        assert_eq!(fs::read_dir(&lock).unwrap().count(), 0);
        assert_eq!(fs::read_dir(home).unwrap().count(), 2);
        fs::write(&file, b"{").unwrap();
        assert!(read_settings(home).is_err());
        fs::write(&file, original).unwrap();
        fs::remove_dir(&lock).unwrap();
        assert_eq!(
            read_settings(home).unwrap()["schemaVersion"],
            SETTINGS_SCHEMA_VERSION
        );
        assert!(!lock.exists());
    }

    #[test]
    fn onboarding_and_quota_sync_fields_validate_and_persist() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();

        let (_, merged) = merge_settings_raw(
            home,
            json!({
                "onboardingCompleted": true,
                "syncRuntimeQuotas": false,
                "customFutureKey": "keep-me"
            })
            .as_object()
            .unwrap()
            .clone(),
        )
        .unwrap();
        assert_eq!(merged["onboardingCompleted"], true);
        assert_eq!(merged["syncRuntimeQuotas"], false);
        assert_eq!(merged["customFutureKey"], "keep-me");
        let reloaded = read_settings(home).unwrap();
        assert_eq!(reloaded["onboardingCompleted"], true);
        assert_eq!(reloaded["syncRuntimeQuotas"], false);
        assert_eq!(reloaded["customFutureKey"], "keep-me");
        assert_eq!(reloaded["schemaVersion"], SETTINGS_SCHEMA_VERSION);

        let err = merge_settings_raw(
            home,
            json!({ "onboardingCompleted": "yes" })
                .as_object()
                .unwrap()
                .clone(),
        )
        .unwrap_err();
        assert!(err.message.contains("INVALID_onboardingCompleted"));

        let err2 = merge_settings_raw(
            home,
            json!({ "syncRuntimeQuotas": 123 })
                .as_object()
                .unwrap()
                .clone(),
        )
        .unwrap_err();
        assert!(err2.message.contains("INVALID_syncRuntimeQuotas"));
    }
}
