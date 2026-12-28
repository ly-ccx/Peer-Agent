//! Bot profile store: canonical source of truth is `projects/<workspaceId>/profile.json`.
//!
//! Matches `packages/runtime-node/src/project-agent/bot-profile-store.mjs` and
//! `packages/protocol/src/project.ts` (ADR 84, ADR 85 §7). Unknown fields are
//! preserved via `extra` so TS/Rust round-trips never strip future metadata.

use crate::{ProjectError, atomic_write, fnv1a_utf16, is_valid_workspace_id, now_iso};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

mod roster;
fn edit_default() -> bool {
    true
}
fn is_true(b: &bool) -> bool {
    *b
}
fn is_zero(n: &u64) -> bool {
    *n == 0
}
const NAME_MAX: usize = 40;
const MAX_PROFILE_BYTES: u64 = 2 * 1024 * 1024;
const AVATAR_BYTES: u64 = 1024 * 1024;

pub const BOT_AVATAR_SHAPES: [&str; 8] = [
    "circle", "square", "triangle", "diamond", "hex", "pill", "star", "arch",
];

pub const BOT_AVATAR_COLORS: [&str; 8] = [
    "#6474e5", "#f36d63", "#f4ad45", "#61b68c", "#a884e5", "#e774ad", "#55bac7", "#a8a59f",
];

pub const BOT_AVATAR_HEADS: [&str; 8] = [
    "none",
    "beret",
    "glasses",
    "beanie",
    "vermeer",
    "straw",
    "headphones",
    "crown",
];

pub const BOT_AVATAR_NECKS: [&str; 7] = [
    "none", "bowtie", "scarf", "sweater", "moon", "sailor", "cape",
];

// Keep in sync with resolveLegacyBotAvatarShape in the TS protocol.
const LEGACY_ROTATION_ORDER: [&str; 8] = [
    "circle", "square", "pill", "arch", "hex", "diamond", "triangle", "star",
];

fn resolve_legacy_avatar_shape(shape: &str, variant: u32) -> &'static str {
    let index = LEGACY_ROTATION_ORDER
        .iter()
        .position(|&item| item == shape)
        .unwrap_or(0);
    LEGACY_ROTATION_ORDER[(index + variant as usize) % LEGACY_ROTATION_ORDER.len()]
}

pub const BOT_COMMUNICATION_STYLES: [&str; 4] = ["natural", "concise", "detailed", "technical"];
pub const BOT_PROFILE_COMMUNICATION_STYLES: [&str; 5] =
    ["inherit", "natural", "concise", "detailed", "technical"];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AvatarPartsPatch<'a> {
    pub shape: Option<&'a str>,
    pub color: Option<&'a str>,
    pub head: Option<&'a str>,
    pub neck: Option<&'a str>,
    pub backdrop: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotAvatar {
    Generated {
        shape: String,
        color: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variant: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        head: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        neck: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backdrop: Option<bool>,
    },
    Image {
        #[serde(rename = "ref")]
        image_ref: String,
    },
}

/// Deterministic avatar generator matching `packages/protocol/src/project.ts#generateAvatar`.
pub fn generate_avatar(key: &str) -> BotAvatar {
    let hash = fnv1a_utf16(key);
    let shape = BOT_AVATAR_SHAPES[(hash as usize) % BOT_AVATAR_SHAPES.len()].to_owned();
    let color = BOT_AVATAR_COLORS[((hash >> 16) as usize) % BOT_AVATAR_COLORS.len()].to_owned();
    let variant = (hash >> 8) % 32;
    BotAvatar::Generated {
        shape,
        color,
        variant: Some(variant),
        head: None,
        neck: None,
        backdrop: None,
    }
}

/// Strip control characters and zero-width/bidi controls; trim and cap at 40 Unicode scalars.
pub fn clean_display_name(value: &str) -> String {
    let stripped: String = value
        .chars()
        .filter(|&c| {
            let code = c as u32;
            !((code <= 0x1f || code == 0x7f)
                || (0x200b..=0x200f).contains(&code)
                || (0x202a..=0x202e).contains(&code))
        })
        .collect();
    stripped.trim().chars().take(NAME_MAX).collect()
}

/// Bot-level Skill & MCP mounting overrides inherited by all derived child work sessions.
/// Absent or empty means inherit global/workspace defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCapabilityPolicy {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_skill_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_skill_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_mcp_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_mcp_ids: Vec<String>,
}

impl BotCapabilityPolicy {
    pub fn is_empty(&self) -> bool {
        self.enabled_skill_ids.is_empty()
            && self.disabled_skill_ids.is_empty()
            && self.enabled_mcp_ids.is_empty()
            && self.disabled_mcp_ids.is_empty()
    }

    pub fn effective_skill_enabled(&self, skill_id: &str, default_enabled: bool) -> bool {
        if self.disabled_skill_ids.iter().any(|x| x == skill_id) {
            false
        } else if self.enabled_skill_ids.iter().any(|x| x == skill_id) {
            true
        } else {
            default_enabled
        }
    }

    pub fn effective_mcp_enabled(&self, mcp_id: &str, default_enabled: bool) -> bool {
        if self.disabled_mcp_ids.iter().any(|x| x == mcp_id) {
            false
        } else if self.enabled_mcp_ids.iter().any(|x| x == mcp_id) {
            true
        } else {
            default_enabled
        }
    }

    pub fn normalize(self) -> Option<Self> {
        let dedup = |items: Vec<String>| -> Vec<String> {
            let mut seen = HashSet::new();
            items
                .into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty() && seen.insert(s.clone()))
                .collect()
        };
        let disabled_skill_ids = dedup(self.disabled_skill_ids);
        let enabled_skill_ids: Vec<String> = dedup(self.enabled_skill_ids)
            .into_iter()
            .filter(|id| !disabled_skill_ids.contains(id))
            .collect();
        let disabled_mcp_ids = dedup(self.disabled_mcp_ids);
        let enabled_mcp_ids: Vec<String> = dedup(self.enabled_mcp_ids)
            .into_iter()
            .filter(|id| !disabled_mcp_ids.contains(id))
            .collect();
        let normalized = Self {
            enabled_skill_ids,
            disabled_skill_ids,
            enabled_mcp_ids,
            disabled_mcp_ids,
        };
        (!normalized.is_empty()).then_some(normalized)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotKind {
    Project,
    Global,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_bot_defaults: Option<peer_protocol::model_routing::NewBotDefaults>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subagent_roster: Vec<peer_protocol::subagent_roster::BotSubagentProfile>,
    #[serde(default = "edit_default", skip_serializing_if = "is_true")]
    pub allow_chat_roster_edit: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub subagent_roster_revision: u64,
    #[serde(default, skip_serializing)]
    pub(crate) roster_operations: Vec<Value>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_id: Option<String>,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<BotKind>,
    pub display_name: String,
    pub avatar: BotAvatar,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_salt: Option<String>,
    #[serde(default)]
    pub managed: bool,
    /// Immutable root used for direct-conversation ownership and Matter parentage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_conversation_id: Option<String>,
    /// Current direct thread. Absent means the root is still the active thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proactivity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub communication_style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_approval: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance_policy: Option<String>,
    #[serde(default)]
    pub auto_handoff_on_policy_accept: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_policy: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_binding: Option<peer_protocol::runtime_harness::RuntimeBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_policy: Option<BotCapabilityPolicy>,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readme_offer: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub familiarize: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_outcome_policy: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletion_cleanup: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn default_schema_version() -> u32 {
    1
}

fn default_status() -> String {
    "active".to_owned()
}

impl BotProfile {
    pub fn is_global(&self) -> bool {
        self.kind == Some(BotKind::Global)
    }

    pub fn is_active(&self) -> bool {
        self.status == "active"
    }

    pub fn communication_style_str(&self) -> &str {
        self.effective_communication_style("natural")
    }

    pub fn effective_communication_style<'a>(&'a self, global_default: &'a str) -> &'a str {
        match self.communication_style.as_deref() {
            Some(style @ ("natural" | "concise" | "detailed" | "technical")) => style,
            _ => match global_default {
                "natural" | "concise" | "detailed" | "technical" => global_default,
                _ => "natural",
            },
        }
    }

    pub fn acceptance_policy_str(&self) -> &str {
        if self.acceptance_policy.as_deref() == Some("confirm") {
            "confirm"
        } else {
            "auto"
        }
    }

    pub fn plan_approval_str(&self) -> &str {
        match self.plan_approval.as_deref() {
            Some("always") => "always",
            Some("writes") => "writes",
            _ => "never",
        }
    }
}

pub struct CreateBotProfile<'a> {
    pub workspace_id: &'a str,
    pub display_name: &'a str,
    pub managed: bool,
    pub agent_conversation_id: &'a str,
    pub avatar_salt: &'a str,
}

pub struct BotProfileStore {
    projects_dir: PathBuf,
}

fn generated_signature(avatar: &BotAvatar, workspace_id: &str) -> Option<String> {
    let BotAvatar::Generated {
        shape,
        color,
        variant,
        ..
    } = avatar
    else {
        return None;
    };
    let v = variant.unwrap_or_else(|| match generate_avatar(workspace_id) {
        BotAvatar::Generated { variant, .. } => variant.unwrap_or(0),
        BotAvatar::Image { .. } => 0,
    });
    Some(format!("{shape}:{color}:{v}"))
}

fn image_extension_bytes(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes[..4] == [0x89, 0x50, 0x4e, 0x47] {
        return Some("png");
    }
    if bytes.len() >= 3 && bytes[..3] == [0xff, 0xd8, 0xff] {
        return Some("jpg");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    None
}

impl BotProfileStore {
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        Self {
            projects_dir: data_home.as_ref().join("projects"),
        }
    }

    pub(crate) fn profile_file(&self, workspace_id: &str) -> PathBuf {
        self.projects_dir.join(workspace_id).join("profile.json")
    }

    fn project_dir(&self, workspace_id: &str) -> PathBuf {
        self.projects_dir.join(workspace_id)
    }

    fn remove_other_avatar_files(&self, workspace_id: &str, keep_ext: Option<&str>) {
        let dir = self.project_dir(workspace_id);
        for ext in ["png", "jpg", "webp"] {
            if keep_ext == Some(ext) {
                continue;
            }
            let file = dir.join(format!("avatar.{ext}"));
            if file.exists() {
                let _ = fs::remove_file(file);
            }
        }
    }

    pub fn list_workspace_ids(&self) -> Vec<String> {
        self.checked_workspace_ids().unwrap_or_default()
    }

    pub(crate) fn checked_workspace_ids(&self) -> Result<Vec<String>, ProjectError> {
        let unavailable = |_| ProjectError::code("ROSTER_UNAVAILABLE");
        let entries = fs::read_dir(&self.projects_dir).map_err(unavailable)?;
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry.map_err(unavailable)?;
            let ft = entry.file_type().map_err(unavailable)?;
            if !ft.is_dir() {
                continue;
            }
            if let Some(name) = entry.file_name().to_str()
                && is_valid_workspace_id(name)
            {
                ids.push(name.to_owned());
            }
        }
        ids.sort();
        Ok(ids)
    }

    pub fn read(&self, workspace_id: &str) -> Option<BotProfile> {
        self.read_strict_cached(workspace_id).ok().flatten()
    }

    pub fn read_strict(&self, workspace_id: &str) -> Result<Option<BotProfile>, ProjectError> {
        Ok(self
            .read_strict_with_revision(workspace_id)?
            .map(|(profile, _)| profile))
    }

    /// Fast cached profile read for roster scans and hot read paths that do not
    /// need a `SourceRevision` token. On Unix with fine-grained timestamps, a
    /// single `symlink_metadata` stat validates `(dev, ino, size, mtime_ns, ctime_ns)`
    /// without re-reading or SHA-256 hashing `profile.json` on every scan. Coarse
    /// timestamps and non-Unix platforms fall back to `read_strict_with_revision`.
    pub(crate) fn read_strict_cached(
        &self,
        workspace_id: &str,
    ) -> Result<Option<BotProfile>, ProjectError> {
        #[cfg(unix)]
        {
            use std::{
                collections::HashMap,
                os::unix::fs::MetadataExt,
                sync::{OnceLock, RwLock},
            };
            #[derive(Clone, Copy, Debug, Eq, PartialEq)]
            struct FineStamp {
                dev: u64,
                ino: u64,
                size: u64,
                mtime_ns: i64,
                ctime_ns: i64,
            }
            static STAMP_CACHE: OnceLock<RwLock<HashMap<PathBuf, (FineStamp, BotProfile)>>> =
                OnceLock::new();

            if !is_valid_workspace_id(workspace_id) {
                return Err(ProjectError::code("INVALID_WORKSPACE"));
            }
            let target = self.profile_file(workspace_id);
            let corrupt = || ProjectError::code("CORRUPT_PROFILE");
            let meta = match crate::retry_transient_windows_io(|| fs::symlink_metadata(&target)) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(_) => return Err(corrupt()),
            };
            if !meta.is_file() || meta.len() > MAX_PROFILE_BYTES {
                return Err(corrupt());
            }
            let read_stamp = |meta: &fs::Metadata| -> Option<FineStamp> {
                if !meta.is_file() || meta.len() > MAX_PROFILE_BYTES {
                    return None;
                }
                let mtime_ns = meta
                    .mtime()
                    .saturating_mul(1_000_000_000)
                    .saturating_add(meta.mtime_nsec());
                let ctime_ns = meta
                    .ctime()
                    .saturating_mul(1_000_000_000)
                    .saturating_add(meta.ctime_nsec());
                if mtime_ns % 1_000_000_000 == 0 && ctime_ns % 1_000_000_000 == 0 {
                    return None;
                }
                Some(FineStamp {
                    dev: meta.dev(),
                    ino: meta.ino(),
                    size: meta.len(),
                    mtime_ns,
                    ctime_ns,
                })
            };
            if let Some(stamp) = read_stamp(&meta) {
                let cache = STAMP_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
                if let Ok(guard) = cache.read()
                    && let Some((cached_stamp, cached_profile)) = guard.get(&target)
                    && *cached_stamp == stamp
                {
                    return Ok(Some(cached_profile.clone()));
                }
                let parsed = self.read_strict(workspace_id)?;
                if let Some(profile) = &parsed
                    && let Ok(after_meta) =
                        crate::retry_transient_windows_io(|| fs::symlink_metadata(&target))
                    && read_stamp(&after_meta) == Some(stamp)
                    && let Ok(mut guard) = cache.write()
                {
                    if guard.len() > 256 {
                        guard.clear();
                    }
                    guard.insert(target, (stamp, profile.clone()));
                }
                return Ok(parsed);
            }
        }
        self.read_strict(workspace_id)
    }

    /// Reads and validates `profile.json` while capturing its exact `SourceRevision`
    /// in a single before/after check, reusing a process-local parsed cache keyed
    /// by `(canonical_path, SourceRevision)` so unchanged roster scans skip I/O
    /// and double JSON parsing without ever serving stale data.
    pub fn read_strict_with_revision(
        &self,
        workspace_id: &str,
    ) -> Result<Option<(BotProfile, peer_store::SourceRevision)>, ProjectError> {
        self.read_profile_with_revision(workspace_id, true)
    }

    // The roster publisher also takes the profile lock before the catalog.
    // Read the authoritative file without waiting on the projection cache.
    pub(crate) fn try_hold_worker_registration(
        &self,
        workspace: &str,
    ) -> Option<(String, String, impl Drop + use<>)> {
        if !is_valid_workspace_id(workspace) {
            return None;
        }
        let lock = peer_store::DirectoryLock::acquire(
            &self.profile_file(workspace),
            std::time::Duration::ZERO,
            None,
        )
        .ok()?;
        let (profile, _) = self.read_profile_with_revision(workspace, false).ok()??;
        if !profile.is_active() || profile.deletion_cleanup.is_some() {
            return None;
        }
        lock.check_owned().ok()?;
        let policy = profile.plan_approval_str().to_owned();
        Some((profile.registration_id?, policy, lock))
    }

    fn read_profile_with_revision(
        &self,
        workspace_id: &str,
        use_cache: bool,
    ) -> Result<Option<(BotProfile, peer_store::SourceRevision)>, ProjectError> {
        use std::{
            collections::HashMap,
            sync::{OnceLock, RwLock},
        };
        static PROFILE_CACHE: OnceLock<
            RwLock<HashMap<PathBuf, (peer_store::SourceRevision, BotProfile)>>,
        > = OnceLock::new();
        let cache = PROFILE_CACHE.get_or_init(|| RwLock::new(HashMap::new()));

        if !is_valid_workspace_id(workspace_id) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        let target = self.profile_file(workspace_id);
        let corrupt = || ProjectError::code("CORRUPT_PROFILE");
        let before = match crate::retry_transient_windows_io(|| fs::symlink_metadata(&target)) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(corrupt()),
        };
        if !before.is_file() || before.len() > MAX_PROFILE_BYTES {
            return Err(corrupt());
        }
        let revision = peer_store::SourceRevision::read(&target)?;
        if use_cache
            && let Ok(guard) = cache.read()
            && let Some((cached_rev, cached_profile)) = guard.get(&target)
            && *cached_rev == revision
        {
            return Ok(Some((cached_profile.clone(), revision)));
        }
        let raw = crate::retry_transient_windows_io(|| fs::read(&target)).map_err(|_| corrupt())?;
        if peer_store::SourceRevision::read(&target)? != revision {
            return Err(peer_store::StoreError::VersionChanged.into());
        }
        let document: Value = serde_json::from_slice(&raw).map_err(|_| corrupt())?;
        if let Some(value) = document.get("runtimeBinding") {
            let binding: peer_protocol::runtime_harness::RuntimeBinding =
                serde_json::from_value(value.clone())
                    .map_err(|_| ProjectError::code("invalid_runtime_binding"))?;
            binding.validate().map_err(ProjectError::code)?;
        }
        let parsed: BotProfile = serde_json::from_value(document).map_err(|_| corrupt())?;
        if parsed.workspace_id != workspace_id || parsed.display_name.is_empty() {
            return Err(corrupt());
        }
        if use_cache && let Ok(mut guard) = cache.write() {
            if guard.len() > 256 {
                guard.clear();
            }
            guard.insert(target, (revision.clone(), parsed.clone()));
        }
        Ok(Some((parsed, revision)))
    }

    fn occupied_avatars(&self, except_workspace_id: &str) -> HashSet<String> {
        let mut occupied = HashSet::new();
        for id in self.list_workspace_ids() {
            if id == except_workspace_id {
                continue;
            }
            if let Some(profile) = self.read(&id)
                && !profile.is_global()
                && profile.status != "archived"
                && let Some(sig) = generated_signature(&profile.avatar, &id)
            {
                occupied.insert(sig);
            }
        }
        occupied
    }

    pub(crate) fn propose_project_avatar(&self) -> Result<BotAvatar, ProjectError> {
        self.choose_generated_avatar(&uuid::Uuid::new_v4().to_string(), "")
            .map(|(avatar, _)| avatar)
            .ok_or_else(|| ProjectError::code("AVATAR_EXHAUSTED"))
    }

    pub(crate) fn proposed_avatar_available(&self, avatar: &BotAvatar) -> bool {
        generated_signature(avatar, "")
            .is_some_and(|signature| !self.occupied_avatars("").contains(&signature))
    }

    fn choose_generated_avatar(
        &self,
        workspace_id: &str,
        start_salt: &str,
    ) -> Option<(BotAvatar, String)> {
        self.choose_generated_avatar_with_exclusions(workspace_id, start_salt, None, None)
    }

    fn choose_generated_avatar_with_exclusions(
        &self,
        workspace_id: &str,
        start_salt: &str,
        different_from: Option<&str>,
        different_color: Option<&str>,
    ) -> Option<(BotAvatar, String)> {
        let occupied = self.occupied_avatars(workspace_id);
        let start = start_salt.parse::<u64>().unwrap_or(0);
        for numeric_salt in (start..).take(2048) {
            let salt = if numeric_salt == 0 {
                String::new()
            } else {
                numeric_salt.to_string()
            };
            let key = if salt.is_empty() {
                workspace_id.to_owned()
            } else {
                format!("{workspace_id}:{salt}")
            };
            let avatar = generate_avatar(&key);
            let avatar_color = match &avatar {
                BotAvatar::Generated { color, .. } => Some(color.as_str()),
                BotAvatar::Image { .. } => None,
            };
            if let Some(sig) = generated_signature(&avatar, workspace_id)
                && !occupied.contains(&sig)
                && different_from != Some(sig.as_str())
                && different_color.is_none_or(|c| avatar_color != Some(c))
            {
                return Some((avatar, salt));
            }
        }
        None
    }

    fn write(&self, profile: &BotProfile) -> Result<BotProfile, ProjectError> {
        let path = self.profile_file(&profile.workspace_id);
        fs::create_dir_all(self.project_dir(&profile.workspace_id))
            .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        let _lock =
            peer_store::DirectoryLock::acquire(&path, std::time::Duration::from_millis(750), None)?;
        Self::write_locked(&path, profile, &_lock, false)
    }

    fn write_locked(
        path: &Path,
        profile: &BotProfile,
        lock: &peer_store::DirectoryLock,
        bootstrap: bool,
    ) -> Result<BotProfile, ProjectError> {
        let mut document = serde_json::to_value(profile)
            .map_err(|e| ProjectError::new("SERIALIZE_ERROR", e.to_string()))?;
        if !bootstrap {
            document
                .as_object_mut()
                .expect("serialized profile object")
                .remove("kind");
        }
        // Ordinary profile mutations must not roll back a newer policy update.
        match crate::retry_transient_windows_io(|| fs::read(path)) {
            Ok(bytes) => {
                let stored: Map<String, Value> = serde_json::from_slice(&bytes)
                    .map_err(|_| ProjectError::code("invalid_memory_profile"))?;
                let target = document.as_object_mut().expect("serialized profile object");
                if !bootstrap {
                    target.remove("kind");
                    if let Some(kind) = stored.get("kind") {
                        target.insert("kind".into(), kind.clone());
                    }
                    if stored.get("kind").and_then(Value::as_str) == Some("global")
                        && (profile.status != "active"
                            || !profile.managed
                            || profile.deletion_cleanup.is_some())
                    {
                        return Err(ProjectError::code(crate::BUILTIN_GLOBAL_BOT_PROTECTED));
                    }
                }
                target.remove("registrationId");
                if let Some(registration) = stored.get("registrationId") {
                    target.insert("registrationId".into(), registration.clone());
                }
                target.remove("runtimeBinding");
                if let Some(binding) = stored.get("runtimeBinding") {
                    target.insert("runtimeBinding".into(), binding.clone());
                }
                for k in [
                    "subagentRoster",
                    "allowChatRosterEdit",
                    "subagentRosterRevision",
                    "rosterOperations",
                    "newBotDefaults",
                ] {
                    target.remove(k);
                    if let Some(v) = stored.get(k) {
                        target.insert(k.into(), v.clone());
                    }
                }
                target.remove("memoryEnabled");
                if let Some(flag) = stored.get("memoryEnabled") {
                    if !flag.is_boolean() {
                        return Err(ProjectError::code("invalid_memory_profile"));
                    }
                    target.insert("memoryEnabled".into(), flag.clone());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
            Err(err) => return Err(ProjectError::new("IO_ERROR", err.to_string())),
        }
        let mut body = serde_json::to_string_pretty(&document)
            .map_err(|e| ProjectError::new("SERIALIZE_ERROR", e.to_string()))?;
        body.push('\n');
        crate::atomic_write_guarded(path, body.as_bytes(), || Ok(lock.check_owned()?))?;
        serde_json::from_value(document).map_err(|_| ProjectError::code("invalid_memory_profile"))
    }

    /// Persist only the binding proven by the installed database, never the candidate.
    pub fn bind_installed_registration(
        &self,
        workspace: &str,
        kernel: &peer_store::matter::v10::MatterKernelV10,
    ) -> Result<BotProfile, ProjectError> {
        if !is_valid_workspace_id(workspace) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        let lock = self.lock_profile(workspace, false)?;
        let mut profile = self
            .read_strict(workspace)?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let root = profile
            .agent_conversation_id
            .as_deref()
            .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
        let registration = kernel
            .installed_registration(workspace, root)
            .map_err(|_| ProjectError::code("REGISTRATION_CONFLICT"))?;
        if let Some(existing) = &profile.registration_id {
            if existing != &registration {
                return Err(ProjectError::code("REGISTRATION_CONFLICT"));
            }
            return Ok(profile);
        }
        profile.registration_id = Some(registration);
        let mut bytes = serde_json::to_vec_pretty(&profile.disk_document()?)
            .map_err(|_| ProjectError::code("SERIALIZE_ERROR"))?;
        bytes.push(b'\n');
        crate::atomic_write_guarded(&self.profile_file(workspace), &bytes, || {
            Ok(lock.check_owned()?)
        })?;
        Ok(profile)
    }

    /// Create a bot profile idempotently. Returns `(profile, created)`.
    pub fn create(&self, input: &CreateBotProfile<'_>) -> Result<(BotProfile, bool), ProjectError> {
        if !is_valid_workspace_id(input.workspace_id) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        let name = clean_display_name(input.display_name);
        if name.is_empty() {
            return Err(ProjectError::code("INVALID_NAME"));
        }
        let conv = input.agent_conversation_id.trim();
        if conv.is_empty() {
            return Err(ProjectError::code("CONVERSATION_REQUIRED"));
        }
        let path = self.profile_file(input.workspace_id);
        let lock = self.lock_profile(input.workspace_id, false)?;
        if let Some(existing) = self.read_strict(input.workspace_id)? {
            return Ok((existing, false));
        }
        let (avatar, avatar_salt) = self
            .choose_generated_avatar(input.workspace_id, input.avatar_salt)
            .ok_or_else(|| ProjectError::code("AVATAR_EXHAUSTED"))?;
        let mut profile = Self::initial_profile(input, name, conv, avatar, Some(avatar_salt));
        profile.new_bot_defaults = self
            .projects_dir
            .parent()
            .and_then(peer_runtime::model_catalog::new_bot_defaults);
        Ok((Self::write_locked(&path, &profile, &lock, false)?, true))
    }

    fn initial_profile(
        input: &CreateBotProfile<'_>,
        name: String,
        conv: &str,
        avatar: BotAvatar,
        avatar_salt: Option<String>,
    ) -> BotProfile {
        let at = now_iso();
        BotProfile {
            new_bot_defaults: None,
            subagent_roster: vec![],
            allow_chat_roster_edit: true,
            subagent_roster_revision: 0,
            roster_operations: vec![],
            registration_id: Some(uuid::Uuid::new_v4().to_string()),
            schema_version: 1,
            workspace_id: input.workspace_id.to_owned(),
            kind: None,
            display_name: name,
            avatar,
            avatar_salt,
            managed: input.managed,
            agent_conversation_id: Some(conv.to_owned()),
            active_conversation_id: None,
            proactivity: Some("inherit".to_owned()),
            communication_style: None,
            memory_enabled: None,
            plan_approval: None,
            acceptance_policy: None,
            auto_handoff_on_policy_accept: false,
            model_policy: None,
            runtime_binding: None,
            capability_policy: None,
            status: "active".to_owned(),
            readme_offer: None,
            familiarize: None,
            unknown_outcome_policy: None,
            deletion_cleanup: None,
            created_at: Some(at.clone()),
            updated_at: Some(at),
            extra: Map::new(),
        }
    }

    fn lock_profile(
        &self,
        workspace: &str,
        recoverable: bool,
    ) -> Result<peer_store::DirectoryLock, ProjectError> {
        fs::create_dir_all(self.project_dir(workspace))
            .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        let path = self.profile_file(workspace);
        let timeout = std::time::Duration::from_secs(3);
        if recoverable {
            Ok(peer_store::DirectoryLock::acquire_recoverable(
                &path, timeout, None,
            )?)
        } else {
            Ok(peer_store::DirectoryLock::acquire(&path, timeout, None)?)
        }
    }

    pub(crate) fn bootstrap_global(
        &self,
        input: &CreateBotProfile<'_>,
    ) -> Result<BotProfile, ProjectError> {
        let lock = self.lock_profile(input.workspace_id, true)?;
        let current = self.read_strict(input.workspace_id)?;
        let mut profile = match current {
            Some(profile) if profile.is_active() && profile.deletion_cleanup.is_none() => profile,
            Some(_) => return Err(ProjectError::code("ARCHIVED")),
            None => Self::initial_profile(
                input,
                "Peer".to_owned(),
                input.agent_conversation_id,
                BotAvatar::Generated {
                    shape: "star".to_owned(),
                    color: "#6474e5".to_owned(),
                    variant: Some(0),
                    head: Some("none".to_owned()),
                    neck: Some("moon".to_owned()),
                    backdrop: Some(true),
                },
                None,
            ),
        };
        if profile
            .agent_conversation_id
            .as_deref()
            .is_some_and(|id| id != input.agent_conversation_id)
        {
            return Err(ProjectError::code("GLOBAL_BOT_IDENTITY_CONFLICT"));
        }
        let unchanged = profile.is_global()
            && profile.managed
            && profile.agent_conversation_id.is_some()
            && profile
                .familiarize
                .as_ref()
                .is_some_and(|state| state["kind"] == "skipped")
            && profile.readme_offer.is_none();
        if unchanged {
            return Ok(profile);
        }
        profile.kind = Some(BotKind::Global);
        profile.managed = true;
        profile.agent_conversation_id = Some(input.agent_conversation_id.to_owned());
        profile.familiarize = Some(serde_json::json!({ "kind": "skipped" }));
        profile.readme_offer = None;
        Self::write_locked(
            &self.profile_file(input.workspace_id),
            &profile,
            &lock,
            true,
        )
    }

    /// Apply only the binding to the document re-read under the shared profile
    /// lock. Other profile writers preserve this independently owned field.
    pub fn set_runtime_binding(
        &self,
        workspace: &str,
        binding: Option<peer_protocol::runtime_harness::RuntimeBinding>,
    ) -> Result<BotProfile, ProjectError> {
        if !is_valid_workspace_id(workspace) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        let lock = self.lock_profile(workspace, true)?;
        let mut current = self
            .read_strict(workspace)?
            .filter(|p| p.is_active())
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let mut binding = binding;
        if let Some(binding) = &mut binding {
            if binding.fast_mode == Some(true)
                && (binding.model.is_none()
                    || binding.kind == peer_protocol::runtime_harness::RuntimeKind::ClaudeCode)
            {
                binding.fast_mode = Some(false);
            }
            peer_runtime::harness::RuntimeCatalog::validate_binding(binding)
                .map_err(ProjectError::code)?;
            if binding.instance_id.is_some() {
                let home = self
                    .projects_dir
                    .parent()
                    .ok_or_else(|| ProjectError::code("INVALID_PATH"))?;
                peer_runtime::manifest::RuntimeInstanceStore::new(home)
                    .freeze(Some(binding))
                    .map_err(|error| ProjectError::code(error.code))?;
            }
            if binding.kind == peer_protocol::runtime_harness::RuntimeKind::Peer
                && (binding.model.is_some() || binding.effort.is_some())
            {
                let home = self
                    .projects_dir
                    .parent()
                    .ok_or_else(|| ProjectError::code("invalid_data_home"))?;
                for role in ["project_agent", "session_worker"] {
                    let resolved = peer_runtime::model_catalog::resolve_harness_model(
                        home,
                        role,
                        current.model_policy.as_ref(),
                        binding,
                    )
                    .map_err(|e| ProjectError::new(e.code, e.detail))?;
                    if binding.fast_mode == Some(true) && !resolved.entry.supports_fast_mode {
                        binding.fast_mode = Some(false);
                    }
                }
            }
        }
        if current.runtime_binding == binding {
            return Ok(current);
        }
        current.runtime_binding = binding;
        current.updated_at = Some(now_iso());
        let mut bytes = serde_json::to_vec_pretty(&current.disk_document()?)
            .map_err(|_| ProjectError::code("SERIALIZE_ERROR"))?;
        bytes.push(b'\n');
        crate::atomic_write_guarded(&self.profile_file(workspace), &bytes, || {
            Ok(lock.check_owned()?)
        })?;
        Ok(current)
    }

    /// Persist updates to an existing bot profile, preserving immutable `createdAt`.
    pub fn save(&self, mut next: BotProfile) -> Result<BotProfile, ProjectError> {
        if !is_valid_workspace_id(&next.workspace_id) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        let current = self
            .read(&next.workspace_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let name = clean_display_name(&next.display_name);
        if name.is_empty() {
            return Err(ProjectError::code("INVALID_NAME"));
        }
        next.display_name = name;
        next.created_at = current.created_at.or(next.created_at);
        next.updated_at = Some(now_iso());
        self.write(&next)
    }

    pub fn set_proactivity(
        &self,
        workspace_id: &str,
        level: &str,
    ) -> Result<BotProfile, ProjectError> {
        if !matches!(
            level,
            "inherit" | "quiet" | "low" | "standard" | "high" | "muted"
        ) {
            return Err(ProjectError::code("INVALID_PROACTIVITY"));
        }
        let mut profile = self
            .read(workspace_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        profile.proactivity = Some(level.to_owned());
        self.save(profile)
    }

    pub fn archive(&self, workspace_id: &str) -> Result<BotProfile, ProjectError> {
        let mut profile = self
            .read(workspace_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        if profile.is_global() {
            return Err(ProjectError::code(crate::BUILTIN_GLOBAL_BOT_PROTECTED));
        }
        profile.status = "archived".to_owned();
        self.save(profile)
    }

    pub fn regenerate_avatar(&self, workspace_id: &str) -> Result<BotProfile, ProjectError> {
        let mut current = self
            .read(workspace_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let start_salt = current
            .avatar_salt
            .as_deref()
            .and_then(|s| s.parse::<u64>().ok())
            .map(|n| n.saturating_add(1))
            .unwrap_or(1)
            .to_string();
        let current_sig = generated_signature(&current.avatar, workspace_id);
        let current_color = match &current.avatar {
            BotAvatar::Generated { color, .. } => Some(color.as_str()),
            BotAvatar::Image { .. } => None,
        };
        let (avatar, avatar_salt) = self
            .choose_generated_avatar_with_exclusions(
                workspace_id,
                &start_salt,
                current_sig.as_deref(),
                current_color,
            )
            .ok_or_else(|| ProjectError::code("AVATAR_EXHAUSTED"))?;
        current.avatar_salt = Some(avatar_salt);
        current.avatar = avatar;
        self.save(current)
    }

    pub fn set_avatar_color(
        &self,
        workspace_id: &str,
        color: &str,
    ) -> Result<BotProfile, ProjectError> {
        if !BOT_AVATAR_COLORS.contains(&color) {
            return Err(ProjectError::code("INVALID_AVATAR_COLOR"));
        }
        let mut current = self
            .read(workspace_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let base = match &current.avatar {
            BotAvatar::Generated { .. } => current.avatar.clone(),
            BotAvatar::Image { .. } => {
                let salt = current.avatar_salt.as_deref().unwrap_or("");
                let key = if salt.is_empty() {
                    workspace_id.to_owned()
                } else {
                    format!("{workspace_id}:{salt}")
                };
                generate_avatar(&key)
            }
        };
        let occupied = self.occupied_avatars(workspace_id);
        let default_variant = match generate_avatar(workspace_id) {
            BotAvatar::Generated { variant, .. } => variant.unwrap_or(0),
            BotAvatar::Image { .. } => 0,
        };
        let (base_shape, base_variant_opt, base_head, base_neck, base_backdrop) = match &base {
            BotAvatar::Generated {
                shape,
                variant,
                head,
                neck,
                backdrop,
                ..
            } => (
                shape.as_str(),
                *variant,
                head.clone(),
                neck.clone(),
                *backdrop,
            ),
            BotAvatar::Image { .. } => ("circle", Some(default_variant), None, None, None),
        };
        let initial_variant = base_variant_opt.unwrap_or(default_variant);
        let visual_shape = if base_variant_opt.is_some() {
            base_shape
        } else {
            resolve_legacy_avatar_shape(base_shape, initial_variant)
        };
        let mut shape_order = Vec::with_capacity(BOT_AVATAR_SHAPES.len());
        shape_order.push(visual_shape);
        for &candidate in &BOT_AVATAR_SHAPES {
            if candidate != visual_shape {
                shape_order.push(candidate);
            }
        }
        for shape in shape_order {
            for offset in 0..32u32 {
                let candidate = BotAvatar::Generated {
                    shape: shape.to_owned(),
                    color: color.to_owned(),
                    variant: Some((initial_variant + offset) % 32),
                    head: base_head.clone(),
                    neck: base_neck.clone(),
                    backdrop: base_backdrop,
                };
                if let Some(sig) = generated_signature(&candidate, workspace_id)
                    && !occupied.contains(&sig)
                {
                    current.avatar = candidate;
                    return self.save(current);
                }
            }
        }
        Err(ProjectError::code("AVATAR_EXHAUSTED"))
    }

    pub fn set_avatar_parts(
        &self,
        workspace_id: &str,
        patch: AvatarPartsPatch<'_>,
    ) -> Result<BotProfile, ProjectError> {
        if let Some(shape) = patch.shape
            && !BOT_AVATAR_SHAPES.contains(&shape)
        {
            return Err(ProjectError::code("INVALID_AVATAR_PARTS"));
        }
        if let Some(color) = patch.color
            && !BOT_AVATAR_COLORS.contains(&color)
        {
            return Err(ProjectError::code("INVALID_AVATAR_COLOR"));
        }
        if let Some(head) = patch.head
            && !BOT_AVATAR_HEADS.contains(&head)
        {
            return Err(ProjectError::code("INVALID_AVATAR_PARTS"));
        }
        if let Some(neck) = patch.neck
            && !BOT_AVATAR_NECKS.contains(&neck)
        {
            return Err(ProjectError::code("INVALID_AVATAR_PARTS"));
        }
        if !is_valid_workspace_id(workspace_id) {
            return Err(ProjectError::code("NOT_FOUND"));
        }
        let path = self.profile_file(workspace_id);
        if !path.is_file() {
            return Err(ProjectError::code("NOT_FOUND"));
        }
        let _lock =
            peer_store::DirectoryLock::acquire(&path, std::time::Duration::from_millis(750), None)?;
        let mut current = self
            .read(workspace_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let base = match &current.avatar {
            BotAvatar::Generated { .. } => current.avatar.clone(),
            BotAvatar::Image { .. } => {
                let salt = current.avatar_salt.as_deref().unwrap_or("");
                let key = if salt.is_empty() {
                    workspace_id.to_owned()
                } else {
                    format!("{workspace_id}:{salt}")
                };
                generate_avatar(&key)
            }
        };
        let default_variant = match generate_avatar(workspace_id) {
            BotAvatar::Generated { variant, .. } => variant.unwrap_or(0),
            BotAvatar::Image { .. } => 0,
        };
        let (base_shape, base_color, base_variant_opt, base_head, base_neck, base_backdrop) =
            match &base {
                BotAvatar::Generated {
                    shape,
                    color,
                    variant,
                    head,
                    neck,
                    backdrop,
                } => (
                    shape.as_str(),
                    color.as_str(),
                    *variant,
                    head.clone(),
                    neck.clone(),
                    *backdrop,
                ),
                BotAvatar::Image { .. } => (
                    "circle",
                    BOT_AVATAR_COLORS[0],
                    Some(default_variant),
                    None,
                    None,
                    None,
                ),
            };
        let initial_variant = base_variant_opt.unwrap_or(default_variant);
        let resolved_base_shape = if base_variant_opt.is_some() {
            base_shape
        } else {
            resolve_legacy_avatar_shape(base_shape, initial_variant)
        };
        current.avatar = BotAvatar::Generated {
            shape: patch.shape.unwrap_or(resolved_base_shape).to_owned(),
            color: patch.color.unwrap_or(base_color).to_owned(),
            variant: Some(initial_variant),
            head: patch.head.map(str::to_owned).or(base_head),
            neck: patch.neck.map(str::to_owned).or(base_neck),
            backdrop: patch.backdrop.or(base_backdrop),
        };
        let name = clean_display_name(&current.display_name);
        if name.is_empty() {
            return Err(ProjectError::code("INVALID_NAME"));
        }
        current.display_name = name;
        current.updated_at = Some(now_iso());
        Self::write_locked(&path, &current, &_lock, false)
    }

    pub fn install_avatar(
        &self,
        workspace_id: &str,
        source_path: &Path,
    ) -> Result<BotProfile, ProjectError> {
        let mut current = self
            .read(workspace_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let meta = crate::retry_transient_windows_io(|| fs::metadata(source_path))
            .map_err(|_| ProjectError::code("INVALID_IMAGE"))?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > AVATAR_BYTES {
            return Err(ProjectError::code("INVALID_IMAGE"));
        }
        let bytes = crate::retry_transient_windows_io(|| fs::read(source_path))
            .map_err(|_| ProjectError::code("INVALID_IMAGE"))?;
        if bytes.is_empty() || bytes.len() as u64 > AVATAR_BYTES {
            return Err(ProjectError::code("INVALID_IMAGE"));
        }
        let ext =
            image_extension_bytes(&bytes).ok_or_else(|| ProjectError::code("INVALID_IMAGE"))?;
        let dir = self.project_dir(workspace_id);
        fs::create_dir_all(&dir).map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        let file_name = format!("avatar.{ext}");
        atomic_write(&dir.join(&file_name), &bytes)?;
        self.remove_other_avatar_files(workspace_id, Some(ext));
        current.avatar = BotAvatar::Image {
            image_ref: file_name,
        };
        self.save(current)
    }

    pub fn read_avatar(&self, workspace_id: &str) -> Result<(&'static str, Vec<u8>), ProjectError> {
        let profile = self
            .read(workspace_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let image_ref = match &profile.avatar {
            BotAvatar::Image { image_ref } => image_ref.as_str(),
            BotAvatar::Generated { .. } => return Err(ProjectError::code("INVALID_IMAGE")),
        };
        let (mime, expected_ext) = match image_ref {
            "avatar.png" => ("image/png", "png"),
            "avatar.jpg" => ("image/jpeg", "jpg"),
            "avatar.webp" => ("image/webp", "webp"),
            _ => return Err(ProjectError::code("INVALID_IMAGE")),
        };
        let target = self.project_dir(workspace_id).join(image_ref);
        let meta = crate::retry_transient_windows_io(|| fs::symlink_metadata(&target))
            .map_err(|_| ProjectError::code("INVALID_IMAGE"))?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > AVATAR_BYTES {
            return Err(ProjectError::code("INVALID_IMAGE"));
        }
        let bytes = crate::retry_transient_windows_io(|| fs::read(&target))
            .map_err(|_| ProjectError::code("INVALID_IMAGE"))?;
        if image_extension_bytes(&bytes) != Some(expected_ext) {
            return Err(ProjectError::code("INVALID_IMAGE"));
        }
        Ok((mime, bytes))
    }

    /// Read per-bot unknown-outcome policy (`ask` by default); reject corrupt/unsupported tiers.
    pub fn read_unknown_outcome_policy(&self, workspace_id: &str) -> Result<Value, ProjectError> {
        let profile = self
            .read(workspace_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let binding_conv = profile
            .agent_conversation_id
            .as_deref()
            .map(|c| serde_json::json!(c))
            .unwrap_or(Value::Null);
        match profile.unknown_outcome_policy.as_ref() {
            None | Some(Value::Null) => Ok(serde_json::json!({
                "workspaceId": workspace_id,
                "agentConversationId": binding_conv,
                "tier": "ask",
            })),
            Some(stored) => {
                let tier = stored["tier"]
                    .as_str()
                    .filter(|t| matches!(*t, "ask" | "bot_verified"))
                    .ok_or_else(|| ProjectError::code("UNKNOWN_OUTCOME_POLICY_UNSUPPORTED"))?;
                let policy_id = stored["policyId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ProjectError::code("UNKNOWN_OUTCOME_POLICY_UNSUPPORTED"))?;
                let revision = stored["revision"]
                    .as_u64()
                    .filter(|r| *r >= 1)
                    .ok_or_else(|| ProjectError::code("UNKNOWN_OUTCOME_POLICY_UNSUPPORTED"))?;
                let updated_at = stored["updatedAt"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ProjectError::code("UNKNOWN_OUTCOME_POLICY_UNSUPPORTED"))?;
                let mut out = serde_json::json!({
                    "workspaceId": workspace_id,
                    "agentConversationId": binding_conv,
                    "tier": tier,
                    "policyId": policy_id,
                    "revision": revision,
                    "updatedAt": updated_at,
                });
                if let Some(delegated_at) = stored["delegatedAt"].as_str().filter(|s| !s.is_empty())
                {
                    out["delegatedAt"] = Value::String(delegated_at.to_owned());
                }
                Ok(out)
            }
        }
    }

    /// Update per-bot unknown-outcome policy (`ask` | `bot_verified`). Stamps `delegatedAt`
    /// when delegating (`ask` -> `bot_verified`) and preserves `policyId` across revisions.
    pub fn set_unknown_outcome_policy(
        &self,
        workspace_id: &str,
        tier: &str,
    ) -> Result<Value, ProjectError> {
        if !matches!(tier, "ask" | "bot_verified") {
            return Err(ProjectError::code("INVALID_UNKNOWN_OUTCOME_TIER"));
        }
        let mut current = self
            .read(workspace_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let stored = current
            .unknown_outcome_policy
            .as_ref()
            .filter(|v| !v.is_null());
        if let Some(existing) = stored
            && !existing["tier"]
                .as_str()
                .is_some_and(|t| matches!(t, "ask" | "bot_verified"))
        {
            return Err(ProjectError::code("UNKNOWN_OUTCOME_POLICY_UNSUPPORTED"));
        }
        let stored_tier = stored.and_then(|v| v["tier"].as_str());
        let at = now_iso();
        let delegated_at = if stored_tier != Some("bot_verified") && tier == "bot_verified" {
            Some(at.clone())
        } else {
            stored
                .and_then(|v| v["delegatedAt"].as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let policy_id = stored
            .and_then(|v| v["policyId"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("policy-{}", uuid::Uuid::new_v4()));
        let revision = stored.and_then(|v| v["revision"].as_u64()).unwrap_or(0) + 1;
        let mut policy = serde_json::json!({
            "tier": tier,
            "policyId": policy_id,
            "revision": revision,
            "updatedAt": at,
        });
        if let Some(ref d) = delegated_at {
            policy["delegatedAt"] = Value::String(d.clone());
        }
        let binding_conv = current
            .agent_conversation_id
            .as_deref()
            .map(|c| serde_json::json!(c))
            .unwrap_or(Value::Null);
        current.unknown_outcome_policy = Some(policy);
        self.save(current)?;

        let mut out = serde_json::json!({
            "workspaceId": workspace_id,
            "agentConversationId": binding_conv,
            "tier": tier,
            "policyId": policy_id,
            "revision": revision,
            "updatedAt": at,
        });
        if let Some(d) = delegated_at {
            out["delegatedAt"] = Value::String(d);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn registration_is_host_owned_and_never_reused() {
        let home = tempdir().unwrap();
        let store = BotProfileStore::new(home.path());
        let input = CreateBotProfile {
            workspace_id: "ws-reg",
            display_name: "Registered",
            managed: false,
            agent_conversation_id: "root",
            avatar_salt: "",
        };
        let (mut profile, _) = store.create(&input).unwrap();
        let original = profile.registration_id.clone().unwrap();
        profile.registration_id = Some(uuid::Uuid::new_v4().to_string());
        assert_eq!(
            store.save(profile).unwrap().registration_id.as_ref(),
            Some(&original)
        );
        let mut k = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
        let first = k.register_bot(input.workspace_id, &original).unwrap();
        assert_eq!(
            k.register_bot(input.workspace_id, &original).unwrap(),
            first
        );
        std::fs::remove_file(store.profile_file(input.workspace_id)).unwrap();
        let (new, _) = store.create(&input).unwrap();
        let replacement = new.registration_id.unwrap();
        assert_ne!(original, replacement);
        assert_ne!(
            first,
            k.register_bot(input.workspace_id, &replacement).unwrap()
        );
    }

    #[test]
    fn ordinary_profile_fixture_is_byte_stable_across_kind_aware_reads() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotProfileStore::new(dir.path());
        let workspace = "a28421b8-08eb-4d5b-8301-9a782ad86787";
        let profile_path = store.profile_file(workspace);
        let original = concat!(
            "{\n",
            "  \"schemaVersion\": 1,\n",
            "  \"workspaceId\": \"a28421b8-08eb-4d5b-8301-9a782ad86787\",\n",
            "  \"displayName\": \"Ordinary\",\n",
            "  \"avatar\": {\n",
            "    \"kind\": \"generated\",\n",
            "    \"shape\": \"star\",\n",
            "    \"color\": \"#6474e5\"\n",
            "  },\n",
            "  \"managed\": false,\n",
            "  \"agentConversationId\": \"ordinary-chat\",\n",
            "  \"autoHandoffOnPolicyAccept\": false,\n",
            "  \"status\": \"active\",\n",
            "  \"futureField\": [\n",
            "    42\n",
            "  ]\n",
            "}\n",
        );
        crate::atomic_write(&profile_path, original.as_bytes()).unwrap();
        let (profile, created) = store
            .create(&CreateBotProfile {
                workspace_id: workspace,
                display_name: "ignored",
                managed: false,
                agent_conversation_id: "ignored",
                avatar_salt: "",
            })
            .unwrap();
        assert!(!created && !profile.is_global());
        assert_eq!(profile.kind, None);
        assert_eq!(profile.extra["futureField"], serde_json::json!([42]));
        assert_eq!(std::fs::read(&profile_path).unwrap(), original.as_bytes());
        let mut encoded =
            serde_json::to_string_pretty(&serde_json::to_value(profile).unwrap()).unwrap();
        encoded.push('\n');
        assert_eq!(encoded.as_bytes(), original.as_bytes());
    }

    #[test]
    fn stale_profile_save_preserves_concurrent_runtime_patch() {
        let dir = tempdir().unwrap();
        let store = BotProfileStore::new(dir.path());
        let ws = "a28421b8-08eb-4d5b-8301-9a782ad86787";
        let (mut stale, _) = store
            .create(&CreateBotProfile {
                workspace_id: ws,
                display_name: "Before",
                managed: false,
                agent_conversation_id: "chat",
                avatar_salt: "",
            })
            .unwrap();
        let binding = peer_protocol::runtime_harness::RuntimeBinding::default();
        stale.display_name = "After".into();
        std::thread::scope(|scope| {
            scope.spawn(|| store.save(stale).unwrap());
            scope.spawn(|| {
                store
                    .set_runtime_binding(ws, Some(binding.clone()))
                    .unwrap()
            });
        });
        let current = store.read_strict(ws).unwrap().unwrap();
        assert_eq!(current.display_name, "After");
        assert_eq!(current.runtime_binding.as_ref(), Some(&binding));
        store.set_runtime_binding(ws, None).unwrap();
        assert!(
            !std::fs::read_to_string(store.profile_file(ws))
                .unwrap()
                .contains("runtimeBinding")
        );
    }

    #[test]
    fn avatar_hash_and_profile_roundtrip_match_protocol() {
        // Matches JS fnv1a("ws-1") deterministically.
        let a1 = generate_avatar("ws-1");
        let a2 = generate_avatar("ws-1");
        assert_eq!(a1, a2);
        assert_eq!(clean_display_name("  /foo\\bar\x07... "), "/foo\\bar...");
        assert_eq!(
            clean_display_name("UI/UX: 客服? <v2>*"),
            "UI/UX: 客服? <v2>*"
        );
        assert_eq!(clean_display_name("  笔记. "), "笔记.");
        assert_eq!(clean_display_name("a\\b."), "a\\b.");
        assert_eq!(clean_display_name(".."), "..");
        assert_eq!(clean_display_name("CON"), "CON");
        assert_eq!(clean_display_name(" \u{200b}\u{202e}\x00\x7f "), "");
        assert_eq!(
            clean_display_name(&format!("\x01{}", "甲".repeat(41))),
            "甲".repeat(40)
        );

        let dir = tempdir().unwrap();
        let store = BotProfileStore::new(dir.path());
        let (created, is_new) = store
            .create(&CreateBotProfile {
                workspace_id: "ws-1",
                display_name: "Peer Bot",
                managed: false,
                agent_conversation_id: "conv-1",
                avatar_salt: "",
            })
            .unwrap();
        assert!(is_new);
        assert_eq!(created.display_name, "Peer Bot");
        assert!(created.is_active());

        // Idempotent second create returns existing profile.
        let (again, is_new2) = store
            .create(&CreateBotProfile {
                workspace_id: "ws-1",
                display_name: "Different",
                managed: false,
                agent_conversation_id: "conv-2",
                avatar_salt: "",
            })
            .unwrap();
        assert!(!is_new2);
        assert_eq!(again.display_name, "Peer Bot");
    }

    #[test]
    fn profile_save_preserves_malformed_memory_switch() {
        let dir = tempdir().unwrap();
        let store = BotProfileStore::new(dir.path());
        let (mut profile, _) = store
            .create(&CreateBotProfile {
                workspace_id: "ws-1",
                display_name: "Peer Bot",
                managed: false,
                agent_conversation_id: "conv-1",
                avatar_salt: "",
            })
            .unwrap();
        let file = store.profile_file("ws-1");
        let mut document: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        document["memoryEnabled"] = Value::Null;
        let original = serde_json::to_vec(&document).unwrap();
        fs::write(&file, &original).unwrap();

        profile.display_name = "Renamed".into();
        assert_eq!(
            store.save(profile).unwrap_err().code,
            "invalid_memory_profile"
        );
        assert_eq!(fs::read(file).unwrap(), original);
    }

    #[test]
    fn unknown_outcome_policy_delegates_revokes_and_rejects_unsupported() {
        let dir = tempdir().unwrap();
        let store = BotProfileStore::new(dir.path());
        store
            .create(&CreateBotProfile {
                workspace_id: "ws-1",
                display_name: "Policy Bot",
                managed: false,
                agent_conversation_id: "conv-1",
                avatar_salt: "",
            })
            .unwrap();

        let initial = store.read_unknown_outcome_policy("ws-1").unwrap();
        assert_eq!(initial["tier"], "ask");
        assert_eq!(initial["agentConversationId"], "conv-1");

        let delegated = store
            .set_unknown_outcome_policy("ws-1", "bot_verified")
            .unwrap();
        assert_eq!(delegated["tier"], "bot_verified");
        assert_eq!(delegated["revision"], 1);
        let first_delegated_at = delegated["delegatedAt"].as_str().unwrap().to_owned();
        let policy_id = delegated["policyId"].as_str().unwrap().to_owned();

        let revoked = store.set_unknown_outcome_policy("ws-1", "ask").unwrap();
        assert_eq!(revoked["tier"], "ask");
        assert_eq!(revoked["revision"], 2);
        assert_eq!(revoked["policyId"], policy_id);
        assert_eq!(revoked["delegatedAt"], first_delegated_at);

        let again = store
            .set_unknown_outcome_policy("ws-1", "bot_verified")
            .unwrap();
        assert_eq!(again["revision"], 3);
        assert_eq!(again["policyId"], policy_id);

        assert_eq!(
            store
                .set_unknown_outcome_policy("ws-1", "auto")
                .unwrap_err()
                .code,
            "INVALID_UNKNOWN_OUTCOME_TIER"
        );
        assert_eq!(
            store
                .read_unknown_outcome_policy("missing")
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );

        let mut profile = store.read("ws-1").unwrap();
        profile.unknown_outcome_policy = Some(serde_json::json!({
            "tier": "auto",
            "policyId": "bad",
            "revision": 1,
            "updatedAt": "2026-11-09T00:00:00.000Z",
        }));
        store.save(profile).unwrap();
        assert_eq!(
            store.read_unknown_outcome_policy("ws-1").unwrap_err().code,
            "UNKNOWN_OUTCOME_POLICY_UNSUPPORTED"
        );
        assert_eq!(
            store
                .set_unknown_outcome_policy("ws-1", "ask")
                .unwrap_err()
                .code,
            "UNKNOWN_OUTCOME_POLICY_UNSUPPORTED"
        );
    }

    #[test]
    fn avatar_regenerate_recolor_install_and_read_roundtrip() {
        let dir = tempdir().unwrap();
        let store = BotProfileStore::new(dir.path());
        let (created, _) = store
            .create(&CreateBotProfile {
                workspace_id: "ws-av",
                display_name: "Avatar Bot",
                managed: false,
                agent_conversation_id: "conv-av",
                avatar_salt: "",
            })
            .unwrap();
        let BotAvatar::Generated {
            color: initial_color,
            ..
        } = &created.avatar
        else {
            panic!("expected generated avatar");
        };

        let regen = store.regenerate_avatar("ws-av").unwrap();
        let BotAvatar::Generated {
            color: regen_color, ..
        } = &regen.avatar
        else {
            panic!("expected generated avatar after regen");
        };
        assert_ne!(regen_color, initial_color);
        assert_ne!(regen.avatar_salt, created.avatar_salt);

        let target_color = BOT_AVATAR_COLORS
            .iter()
            .copied()
            .find(|c| *c != regen_color.as_str())
            .unwrap();
        let recolored = store.set_avatar_color("ws-av", target_color).unwrap();
        assert!(matches!(
            &recolored.avatar,
            BotAvatar::Generated { color, .. } if color == target_color
        ));
        assert_eq!(
            store.set_avatar_color("ws-av", "#000000").unwrap_err().code,
            "INVALID_AVATAR_COLOR"
        );

        // Generated avatar has no raster image bytes.
        assert_eq!(
            store.read_avatar("ws-av").unwrap_err().code,
            "INVALID_IMAGE"
        );

        let src_dir = tempdir().unwrap();
        let png_src = src_dir.path().join("icon.png");
        let png_bytes = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
        fs::write(&png_src, &png_bytes).unwrap();
        let installed = store.install_avatar("ws-av", &png_src).unwrap();
        assert_eq!(
            installed.avatar,
            BotAvatar::Image {
                image_ref: "avatar.png".to_owned()
            }
        );
        let (mime, read_bytes) = store.read_avatar("ws-av").unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(read_bytes, png_bytes);

        // Replacing same extension overwrites atomically without delete-pending gap.
        let png_bytes_v2 = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 9, 8, 7];
        fs::write(&png_src, &png_bytes_v2).unwrap();
        let installed_v2 = store.install_avatar("ws-av", &png_src).unwrap();
        assert_eq!(
            installed_v2.avatar,
            BotAvatar::Image {
                image_ref: "avatar.png".to_owned()
            }
        );
        let (mime_v2, read_bytes_v2) = store.read_avatar("ws-av").unwrap();
        assert_eq!(mime_v2, "image/png");
        assert_eq!(read_bytes_v2, png_bytes_v2);

        // Replacing with WebP removes previous avatar.png.
        let webp_src = src_dir.path().join("icon.webp");
        let webp_bytes = b"RIFF1234WEBPbytes".to_vec();
        fs::write(&webp_src, &webp_bytes).unwrap();
        let installed_webp = store.install_avatar("ws-av", &webp_src).unwrap();
        assert_eq!(
            installed_webp.avatar,
            BotAvatar::Image {
                image_ref: "avatar.webp".to_owned()
            }
        );
        assert!(!dir.path().join("projects/ws-av/avatar.png").exists());
        let (webp_mime, read_webp) = store.read_avatar("ws-av").unwrap();
        assert_eq!(webp_mime, "image/webp");
        assert_eq!(read_webp, webp_bytes);

        // Corrupt / wrong header fails closed.
        let bad_src = src_dir.path().join("bad.png");
        fs::write(&bad_src, b"not-an-image").unwrap();
        assert_eq!(
            store.install_avatar("ws-av", &bad_src).unwrap_err().code,
            "INVALID_IMAGE"
        );
        fs::write(dir.path().join("projects/ws-av/avatar.webp"), b"corrupt").unwrap();
        assert_eq!(
            store.read_avatar("ws-av").unwrap_err().code,
            "INVALID_IMAGE"
        );
    }

    #[test]
    fn avatar_parts_patch_validates_preserves_and_roundtrips() {
        let dir = tempdir().unwrap();
        let store = BotProfileStore::new(dir.path());
        store
            .create(&CreateBotProfile {
                workspace_id: "ws-parts",
                display_name: "Studio Cat",
                managed: false,
                agent_conversation_id: "conv-parts",
                avatar_salt: "",
            })
            .unwrap();

        let customized = store
            .set_avatar_parts(
                "ws-parts",
                AvatarPartsPatch {
                    shape: Some("diamond"),
                    color: Some("#55bac7"),
                    head: Some("glasses"),
                    neck: Some("bowtie"),
                    backdrop: Some(false),
                },
            )
            .unwrap();
        assert!(matches!(
            &customized.avatar,
            BotAvatar::Generated {
                shape,
                color,
                head: Some(head),
                neck: Some(neck),
                backdrop: Some(false),
                ..
            } if shape == "diamond" && color == "#55bac7" && head == "glasses" && neck == "bowtie"
        ));

        // Partial color patch preserves custom shape/head/neck/backdrop.
        let recolored = store
            .set_avatar_parts(
                "ws-parts",
                AvatarPartsPatch {
                    color: Some("#f36d63"),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(matches!(
            &recolored.avatar,
            BotAvatar::Generated {
                shape,
                color,
                head: Some(head),
                neck: Some(neck),
                backdrop: Some(false),
                ..
            } if shape == "diamond" && color == "#f36d63" && head == "glasses" && neck == "bowtie"
        ));

        // Legacy set_avatar_color also preserves custom parts.
        let legacy_color = store.set_avatar_color("ws-parts", "#61b68c").unwrap();
        assert!(matches!(
            &legacy_color.avatar,
            BotAvatar::Generated {
                color,
                head: Some(head),
                neck: Some(neck),
                backdrop: Some(false),
                ..
            } if color == "#61b68c" && head == "glasses" && neck == "bowtie"
        ));

        // Invalid values are rejected cleanly.
        assert_eq!(
            store
                .set_avatar_parts(
                    "ws-parts",
                    AvatarPartsPatch {
                        head: Some("wizard"),
                        ..Default::default()
                    }
                )
                .unwrap_err()
                .code,
            "INVALID_AVATAR_PARTS"
        );
        assert_eq!(
            store
                .set_avatar_parts(
                    "ws-parts",
                    AvatarPartsPatch {
                        neck: Some("chain"),
                        ..Default::default()
                    }
                )
                .unwrap_err()
                .code,
            "INVALID_AVATAR_PARTS"
        );
        assert_eq!(
            store
                .set_avatar_parts(
                    "ws-parts",
                    AvatarPartsPatch {
                        color: Some("#000000"),
                        ..Default::default()
                    }
                )
                .unwrap_err()
                .code,
            "INVALID_AVATAR_COLOR"
        );
    }
    #[test]
    fn avatar_parts_freeze_legacy_coat_and_roundtrip_explicit_none() {
        let dir = tempdir().unwrap();
        let store = BotProfileStore::new(dir.path());
        let initial = store
            .create(&CreateBotProfile {
                workspace_id: "legacy",
                display_name: "Legacy Cat",
                managed: false,
                agent_conversation_id: "conv-legacy",
                avatar_salt: "",
            })
            .unwrap()
            .0;
        for legacy_neck in [
            None,
            Some(Value::Null),
            Some(json!("")),
            Some(json!("retired")),
            Some(json!("scarf")),
        ] {
            let mut document = serde_json::to_value(&initial).unwrap();
            document["avatar"] = json!({
                "kind": "generated", "shape": "pill", "color": "#0891b2", "backdrop": false,
                "retiredKey": "discarded",
            });
            if let Some(value) = &legacy_neck {
                document["avatar"]["neck"] = value.clone();
            }
            fs::write(
                store.profile_file("legacy"),
                serde_json::to_vec(&document).unwrap(),
            )
            .unwrap();

            let saved = store
                .set_avatar_parts(
                    "legacy",
                    AvatarPartsPatch {
                        head: Some("beret"),
                        ..Default::default()
                    },
                )
                .unwrap();
            let mut expected = json!({
                "kind": "generated", "shape": "star", "color": "#0891b2", "backdrop": false,
                "variant": serde_json::to_value(generate_avatar("legacy")).unwrap()["variant"],
                "head": "beret",
            });
            if let Some(value) = legacy_neck.filter(|value| !value.is_null()) {
                expected["neck"] = value;
            }
            assert_eq!(serde_json::to_value(saved.avatar).unwrap(), expected);
        }

        let mut cleared = store
            .set_avatar_parts(
                "legacy",
                AvatarPartsPatch {
                    head: Some("none"),
                    neck: Some("none"),
                    ..Default::default()
                },
            )
            .unwrap();
        let cleared_avatar = cleared.avatar.clone();
        cleared.display_name = "Renamed".to_owned();
        store.save(cleared).unwrap();
        assert_eq!(store.read("legacy").unwrap().avatar, cleared_avatar);
        let cleared = serde_json::to_value(cleared_avatar).unwrap();
        assert_eq!(cleared["head"], "none");
        assert_eq!(cleared["neck"], "none");
        assert_eq!(cleared["backdrop"], false);
        assert_eq!(cleared["shape"], "star");
        assert_eq!(cleared["color"], "#0891b2");
    }
}
