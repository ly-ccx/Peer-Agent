//! Single-file CAS. Disk is authoritative between operations; dispatch owns an
//! independent snapshot for the lifetime of a turn.
mod origin;
mod removal;
use super::ManifestCatalog;
pub use origin::{WorkerOrigin, WorkerStart};
use peer_protocol::{
    runtime_harness::{RuntimeBinding, RuntimeKind, WorkerRuntimeSpec},
    runtime_manifest::*,
};
use peer_store::{DirectoryLock, StoreError};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    time::Duration,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const MAX_STORE_BYTES: u64 = 1024 * 1024;
const MAX_INSTANCES: usize = 128;
const MAX_REVISION: u64 = (1 << 53) - 1;
const EPOCH: &str = "1970-01-01T00:00:00Z";

#[derive(Debug, Clone, Copy)]
pub struct InstanceStoreError {
    pub code: &'static str,
    pub current_revision: Option<u64>,
}

impl InstanceStoreError {
    pub const fn new(code: &'static str) -> Self {
        Self {
            code,
            current_revision: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrozenRuntimeInstance {
    pub revision: u64,
    pub instance: RuntimeInstanceConfig,
}

pub struct RuntimeInstanceStore {
    path: PathBuf,
}

impl RuntimeInstanceStore {
    pub fn freeze_worker(
        &self,
        requested: Option<&WorkerRuntimeSpec>,
        bot_default: Option<&RuntimeBinding>,
    ) -> Result<(RuntimeBinding, FrozenRuntimeInstance), InstanceStoreError> {
        let (binding, frozen) = if let Some(spec) = requested {
            let snapshot = self.list()?;
            let instance = find_enabled(&snapshot, &spec.instance_id)?.clone();
            let frozen = FrozenRuntimeInstance {
                revision: snapshot.revision,
                instance,
            };
            let kind = frozen.kind();
            let binding = RuntimeBinding {
                kind,
                instance_id: Some(spec.instance_id.clone()),
                model: spec.model.clone(),
                effort: spec.effort.clone(),
                acp_product_id: (kind == RuntimeKind::Acp).then(|| frozen.manifest().id.clone()),
                ..Default::default()
            };
            binding.validate().map_err(InstanceStoreError::new)?;
            (binding, frozen)
        } else {
            let mut binding = bot_default.cloned().unwrap_or_default();
            let frozen = self.freeze(Some(&binding))?;
            binding.instance_id = Some(frozen.instance.settings.instance_id.clone());
            (binding, frozen)
        };
        if !frozen.manifest().capabilities.worker_episode {
            return Err(InstanceStoreError::new(
                "runtime_worker_episode_unavailable",
            ));
        }
        Ok((binding, frozen))
    }

    pub fn new(data_home: &Path) -> Self {
        Self {
            path: data_home.join("runtime-instances.json"),
        }
    }

    pub fn list(&self) -> Result<RuntimeInstanceStoreSnapshot, InstanceStoreError> {
        self.read_catalog().map(|(snapshot, _)| snapshot)
    }

    fn read_catalog(
        &self,
    ) -> Result<(RuntimeInstanceStoreSnapshot, Option<origin::Origins>), InstanceStoreError> {
        self.load_catalog(false)
    }

    fn load_catalog(
        &self,
        immediate: bool,
    ) -> Result<(RuntimeInstanceStoreSnapshot, Option<origin::Origins>), InstanceStoreError> {
        match fs::symlink_metadata(&self.path) {
            Ok(metadata) if metadata.is_file() => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if immediate {
                    return Err(InstanceStoreError::new(
                        "RUNTIME_INSTANCE_CONTINUITY_UNKNOWN",
                    ));
                }
                origin::legacy(&self.path)?;
                return Ok((
                    RuntimeInstanceStoreSnapshot {
                        schema_version: RUNTIME_INSTANCE_SCHEMA_VERSION,
                        revision: 0,
                        default_instance_id: BUILTIN_RUNTIME_INSTANCE_ID.into(),
                        dismissed_manifests: Vec::new(),
                        instances: vec![preset(
                            ManifestCatalog::get("peer").expect("Peer manifest"),
                        )],
                    },
                    None,
                ));
            }
            _ => return Err(InstanceStoreError::new("RUNTIME_INSTANCE_STORE_UNREADABLE")),
        }
        let file = peer_store::open_readonly_nofollow(&self.path)
            .map_err(|_| InstanceStoreError::new("RUNTIME_INSTANCE_STORE_UNREADABLE"))?;
        let mut bytes = Vec::new();
        file.take(MAX_STORE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| InstanceStoreError::new("RUNTIME_INSTANCE_STORE_UNREADABLE"))?;
        let corrupt = InstanceStoreError::new("RUNTIME_INSTANCE_STORE_INVALID");
        if bytes.len() as u64 > MAX_STORE_BYTES {
            return Err(corrupt);
        }
        let (snapshot, origins) = origin::decode(&self.path, &bytes, immediate)?;
        let mut ids = HashSet::new();
        if snapshot.schema_version != RUNTIME_INSTANCE_SCHEMA_VERSION
            || snapshot.revision > MAX_REVISION
            || snapshot.instances.len() > MAX_INSTANCES
            || !snapshot.instances.iter().all(|config| {
                ids.insert(config.settings.instance_id.as_str())
                    && validate_settings(&config.settings).is_ok()
                    && config.builtin
                        == (config.settings.instance_id == BUILTIN_RUNTIME_INSTANCE_ID)
                    && OffsetDateTime::parse(&config.created_at, &Rfc3339).is_ok()
                    && OffsetDateTime::parse(&config.updated_at, &Rfc3339).is_ok()
            })
            || !ids.contains(BUILTIN_RUNTIME_INSTANCE_ID)
            || !snapshot.instances.iter().any(|config| {
                config.settings.instance_id == snapshot.default_instance_id
                    && config.settings.enabled
            })
        {
            return Err(corrupt);
        }
        Ok((snapshot, origins))
    }

    pub fn upsert(
        &self,
        input: RuntimeInstanceUpsertInput,
    ) -> Result<RuntimeInstanceUpsertResult, InstanceStoreError> {
        let (instance, snapshot) = self.update(
            input.expected_revision,
            Some(input.instance.instance_id.clone()),
            |snapshot| {
                let settings = input.instance;
                snapshot
                    .dismissed_manifests
                    .retain(|m| m != &settings.manifest_id);
                validate_settings(&settings)?;
                validate_paths(&settings)?;
                let existing = snapshot
                    .instances
                    .iter_mut()
                    .find(|row| row.settings.instance_id == settings.instance_id);
                let now = OffsetDateTime::now_utc()
                    .format(&Rfc3339)
                    .map_err(|_| InstanceStoreError::new("RUNTIME_INSTANCE_CLOCK_INVALID"))?;
                let instance = RuntimeInstanceConfig {
                    builtin: settings.instance_id == BUILTIN_RUNTIME_INSTANCE_ID,
                    created_at: existing
                        .as_ref()
                        .map_or_else(|| now.clone(), |old| old.created_at.clone()),
                    updated_at: now,
                    settings,
                };
                if let Some(old) = existing {
                    if old.settings.manifest_id != instance.settings.manifest_id {
                        return Err(InstanceStoreError::new(
                            "RUNTIME_INSTANCE_MANIFEST_IMMUTABLE",
                        ));
                    }
                    *old = instance.clone();
                } else if snapshot.instances.len() < MAX_INSTANCES {
                    snapshot.instances.push(instance.clone());
                } else {
                    return Err(InstanceStoreError::new("RUNTIME_INSTANCE_LIMIT"));
                }
                if !instance.settings.enabled
                    && snapshot.default_instance_id == instance.settings.instance_id
                {
                    snapshot.default_instance_id = BUILTIN_RUNTIME_INSTANCE_ID.into();
                }
                Ok(instance)
            },
        )?;
        Ok(RuntimeInstanceUpsertResult {
            revision: snapshot.revision,
            default_instance_id: snapshot.default_instance_id,
            instance,
        })
    }

    /// Fence late observations and pooled sessions before an explicit login.
    pub fn begin_login(&self, id: &str, expected: u64) -> Result<u64, InstanceStoreError> {
        let (_, snapshot) = self.update(Some(expected), Some(id.to_owned()), |snapshot| {
            find_enabled(snapshot, id).map(|_| ())
        })?;
        Ok(snapshot.revision)
    }

    pub fn delete(
        &self,
        input: RuntimeInstanceMutationInput,
    ) -> Result<RuntimeInstanceMutationResult, InstanceStoreError> {
        let ((default_changed, cleanup), snapshot) =
            self.update(input.expected_revision, None, |snapshot| {
                if input.instance_id == BUILTIN_RUNTIME_INSTANCE_ID {
                    return Err(InstanceStoreError::new(
                        "RUNTIME_INSTANCE_BUILTIN_PROTECTED",
                    ));
                }
                let removed = if let Some(index) = snapshot
                    .instances
                    .iter()
                    .position(|row| row.settings.instance_id == input.instance_id)
                {
                    snapshot.instances.remove(index)
                } else {
                    crate::harness::discovered_instances(snapshot)
                        .into_iter()
                        .find(|row| row.settings.instance_id == input.instance_id)
                        .ok_or(InstanceStoreError::new("RUNTIME_INSTANCE_NOT_FOUND"))?
                };
                let cleanup = removal::prepare(
                    self.path.parent().expect("store parent"),
                    &removed.settings,
                    snapshot,
                )?;
                let id = removed.settings.manifest_id;
                if !snapshot.dismissed_manifests.contains(&id) {
                    snapshot.dismissed_manifests.push(id);
                }
                let default_changed = snapshot.default_instance_id == input.instance_id;
                if default_changed {
                    snapshot.default_instance_id = BUILTIN_RUNTIME_INSTANCE_ID.into();
                }
                Ok((default_changed, cleanup))
            })?;
        if let Some(removal) = cleanup {
            removal.finish()?;
        }
        Ok(RuntimeInstanceMutationResult {
            revision: snapshot.revision,
            default_instance_id: snapshot.default_instance_id,
            default_changed,
        })
    }

    /// Core verifies the selected instance's admission before committing this
    /// revision. The CAS keeps that decision bound to the configuration probed.
    pub fn set_default(
        &self,
        instance_id: &str,
        revision: u64,
    ) -> Result<RuntimeInstanceMutationResult, InstanceStoreError> {
        let (default_changed, snapshot) = self.update(Some(revision), None, |snapshot| {
            find_enabled(snapshot, instance_id)?;
            let default_changed = snapshot.default_instance_id != instance_id;
            snapshot.default_instance_id = instance_id.into();
            Ok(default_changed)
        })?;
        Ok(RuntimeInstanceMutationResult {
            revision: snapshot.revision,
            default_instance_id: snapshot.default_instance_id,
            default_changed,
        })
    }

    /// Fence a Core publication with the same generation lock used by
    /// instance edits, without publishing an unrelated catalog revision.
    pub fn with_revision<T>(
        &self,
        expected: u64,
        publish: impl FnOnce() -> T,
    ) -> Result<T, InstanceStoreError> {
        let lock = DirectoryLock::acquire_recoverable(&self.path, Duration::from_millis(750), None)
            .map_err(|_| InstanceStoreError::new("RUNTIME_INSTANCE_STORE_BUSY"))?;
        check_revision(&self.list()?, Some(expected))?;
        lock.check_owned()
            .map_err(|_| InstanceStoreError::new("RUNTIME_INSTANCE_STORE_BUSY"))?;
        Ok(publish())
    }

    fn update<T>(
        &self,
        expected: Option<u64>,
        rotate: Option<String>,
        change: impl FnOnce(&mut RuntimeInstanceStoreSnapshot) -> Result<T, InstanceStoreError>,
    ) -> Result<(T, RuntimeInstanceStoreSnapshot), InstanceStoreError> {
        self.change_catalog(expected, rotate.as_deref(), |snapshot, _| change(snapshot))
    }

    fn change_catalog<T>(
        &self,
        expected: Option<u64>,
        rotate: Option<&str>,
        change: impl FnOnce(
            &mut RuntimeInstanceStoreSnapshot,
            Option<&mut origin::Origins>,
        ) -> Result<T, InstanceStoreError>,
    ) -> Result<(T, RuntimeInstanceStoreSnapshot), InstanceStoreError> {
        fs::create_dir_all(self.path.parent().expect("instance store parent"))
            .map_err(|_| InstanceStoreError::new("RUNTIME_INSTANCE_STORE_UNWRITABLE"))?;
        let lock = DirectoryLock::acquire_recoverable(&self.path, Duration::from_millis(750), None)
            .map_err(|_| InstanceStoreError::new("RUNTIME_INSTANCE_STORE_BUSY"))?;
        let (mut snapshot, mut origins) = self.read_catalog()?;
        if origins.is_some() && expected.is_none() {
            return Err(InstanceStoreError::new(
                "RUNTIME_INSTANCE_REVISION_REQUIRED",
            ));
        }
        check_revision(&snapshot, expected)?;
        let receipt = change(&mut snapshot, origins.as_mut())?;
        if let Some(state) = &mut origins {
            state.sync(&snapshot, rotate)?;
        }
        snapshot.revision = snapshot
            .revision
            .checked_add(1)
            .filter(|revision| *revision <= MAX_REVISION)
            .ok_or(InstanceStoreError::new(
                "RUNTIME_INSTANCE_REVISION_EXHAUSTED",
            ))?;
        self.publish_catalog(&lock, &snapshot, origins)?;
        Ok((receipt, snapshot))
    }
}

pub fn check_revision(
    snapshot: &RuntimeInstanceStoreSnapshot,
    expected: Option<u64>,
) -> Result<(), InstanceStoreError> {
    if expected.is_some_and(|revision| revision != snapshot.revision) {
        return Err(InstanceStoreError {
            code: "RUNTIME_INSTANCE_REVISION_CONFLICT",
            current_revision: Some(snapshot.revision),
        });
    }
    Ok(())
}

pub fn find_enabled<'a>(
    snapshot: &'a RuntimeInstanceStoreSnapshot,
    id: &str,
) -> Result<&'a RuntimeInstanceConfig, InstanceStoreError> {
    let candidate = snapshot
        .instances
        .iter()
        .find(|row| row.settings.instance_id == id)
        .ok_or(InstanceStoreError::new("RUNTIME_INSTANCE_NOT_FOUND"))?;
    if !candidate.settings.enabled {
        return Err(InstanceStoreError::new("RUNTIME_INSTANCE_DISABLED"));
    }
    Ok(candidate)
}

impl RuntimeInstanceStore {
    /// Legacy kind-only bindings resolve only to their own driver. A bare new
    /// selection takes the configured default. Explicit failures never fall
    /// through to another account or to Peer.
    pub fn freeze(
        &self,
        binding: Option<&RuntimeBinding>,
    ) -> Result<FrozenRuntimeInstance, InstanceStoreError> {
        let snapshot = self.list()?;
        let instance = match binding {
            None => find_enabled(&snapshot, &snapshot.default_instance_id)?.clone(),
            Some(binding) => {
                binding.validate().map_err(InstanceStoreError::new)?;
                if binding.profile_override.is_some() {
                    return Err(InstanceStoreError::new("runtime_profile_unavailable"));
                }
                let manifest = match binding.kind {
                    RuntimeKind::Peer => ManifestCatalog::get("peer"),
                    RuntimeKind::Codex => ManifestCatalog::get("codex"),
                    RuntimeKind::ClaudeCode => ManifestCatalog::get("claude_code"),
                    RuntimeKind::Acp => binding
                        .acp_product_id
                        .as_deref()
                        .and_then(ManifestCatalog::get)
                        .filter(|manifest| manifest.transport == RuntimeTransport::AcpStdio),
                }
                .ok_or(InstanceStoreError::new("runtime_kind_reserved"))?;
                let legacy = preset(manifest);
                let id = binding
                    .instance_id
                    .as_deref()
                    .unwrap_or(&legacy.settings.instance_id);
                let selected = match find_enabled(&snapshot, id) {
                    Ok(instance) => instance.clone(),
                    Err(error)
                        if binding.instance_id.is_none()
                            && error.code == "RUNTIME_INSTANCE_NOT_FOUND"
                            && binding.kind != RuntimeKind::Acp =>
                    {
                        legacy
                    }
                    Err(error) => return Err(error),
                };
                if selected.settings.manifest_id != manifest.id {
                    return Err(InstanceStoreError::new(
                        "runtime_instance_manifest_mismatch",
                    ));
                }
                selected
            }
        };
        Ok(FrozenRuntimeInstance {
            revision: snapshot.revision,
            instance,
        })
    }
}

pub fn preset(manifest: &RuntimeManifest) -> RuntimeInstanceConfig {
    let builtin = manifest.category == RuntimeCategory::Builtin;
    RuntimeInstanceConfig {
        settings: RuntimeInstanceSettings {
            instance_id: if builtin {
                BUILTIN_RUNTIME_INSTANCE_ID.into()
            } else {
                format!("{}-default", manifest.id.replace('_', "-"))
            },
            manifest_id: manifest.id.clone(),
            display_name: manifest.display_name.clone(),
            enabled: true,
            auth_mode: manifest.auth_modes[0].id,
            binary_path: None,
            config_dir: None,
            launch_args: vec![],
            idle_release_minutes: IDLE_RELEASE_MINUTES,
        },
        builtin,
        created_at: EPOCH.into(),
        updated_at: EPOCH.into(),
    }
}

pub(crate) fn validate_settings(
    settings: &RuntimeInstanceSettings,
) -> Result<(), InstanceStoreError> {
    let invalid = InstanceStoreError::new("RUNTIME_INSTANCE_INVALID_CONFIG");
    let id = &settings.instance_id;
    if id.is_empty()
        || id.len() > 64
        || !id.as_bytes()[0].is_ascii_lowercase()
        || id.ends_with('-')
        || id.contains("--")
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || settings.display_name.trim() != settings.display_name
        || settings.display_name.is_empty()
        || settings.display_name.len() > 160
        || settings.display_name.chars().any(char::is_control)
        || contains_secret(id)
        || contains_secret(&settings.display_name)
        || !(1..=1440).contains(&settings.idle_release_minutes)
    {
        return Err(invalid);
    }
    let manifest = ManifestCatalog::get(&settings.manifest_id)
        .ok_or(InstanceStoreError::new("RUNTIME_INSTANCE_UNKNOWN_MANIFEST"))?;
    let auth_mode = manifest
        .auth_modes
        .iter()
        .find(|auth| auth.id == settings.auth_mode)
        .ok_or(InstanceStoreError::new("RUNTIME_INSTANCE_AUTH_UNSUPPORTED"))?;
    let builtin = id == BUILTIN_RUNTIME_INSTANCE_ID;
    if builtin != (manifest.category == RuntimeCategory::Builtin)
        || builtin && (!settings.enabled || settings.binary_path.is_some())
        || manifest.category == RuntimeCategory::CustomAcp && settings.binary_path.is_none()
        || settings.config_dir.is_some() && auth_mode.config_dir_env.is_none()
    {
        return Err(invalid);
    }
    for path in [&settings.binary_path, &settings.config_dir]
        .into_iter()
        .flatten()
    {
        if !safe_absolute_path(path) {
            return Err(InstanceStoreError::new("RUNTIME_INSTANCE_INVALID_PATH"));
        }
    }
    // The only custom arguments accepted select stdio ACP mode. Options that
    // could alter policy, inject configuration, pass secrets or invoke a shell
    // cannot reach a spawned process. Native drivers own their protocol args.
    match (manifest.category, settings.launch_args.as_slice()) {
        (_, []) => {}
        (RuntimeCategory::CustomAcp, [arg])
            if matches!(arg.as_str(), "acp" | "--acp" | "--experimental-acp") => {}
        _ => {
            return Err(InstanceStoreError::new(
                "RUNTIME_INSTANCE_INVALID_LAUNCH_ARGS",
            ));
        }
    }
    Ok(())
}

fn validate_paths(settings: &RuntimeInstanceSettings) -> Result<(), InstanceStoreError> {
    if let Some(path) = &settings.binary_path {
        crate::harness::validate_binary_override(Path::new(path))?;
    }
    if let Some(path) = &settings.config_dir
        && !Path::new(path).is_dir()
    {
        return Err(InstanceStoreError::new(
            "RUNTIME_INSTANCE_INVALID_CONFIG_DIR",
        ));
    }
    Ok(())
}

pub(crate) fn safe_absolute_path(value: &str) -> bool {
    use std::path::Path;
    let path = Path::new(value);
    path.is_absolute()
        && value.len() <= 4096
        && !value.chars().any(char::is_control)
        && !value.contains([
            ';', '&', '|', '<', '>', '`', '$', '"', '\'', '%', '!', '?', '*',
        ])
        && !path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        && !contains_secret(value)
}

pub(crate) fn contains_secret(value: &str) -> bool {
    use std::sync::LazyLock;
    static CREDENTIAL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)(?-u:\b)(?:sk-(?:proj-|ant-|live-|test-)?[a-z0-9_-]{8,}",
            r"|gh[pousr]_[a-z0-9_]{8,}|github_pat_[a-z0-9_]{8,}|xox[baprs]-[a-z0-9-]{8,}",
            r"|akia[a-z0-9]{16}|eyJ[a-z0-9_-]{8,}\.[a-z0-9_-]{8,}\.[a-z0-9_-]{8,}",
            r"|bearer\s+|api[_-]?key\s*[:=]|token\s*[:=]|password\s*[:=]",
            r"|secret\s*[:=]|cookie\s*[:=])"
        ))
        .expect("credential pattern")
    });
    CREDENTIAL.is_match(value)
}

/// Admission requires a credential value. Keep the broader redaction matcher
/// for metadata and any preview that could disclose user data.
pub(crate) fn contains_high_confidence_secret(value: &str) -> bool {
    use std::sync::LazyLock;

    static FORMATS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)(?-u:\b)(?:sk-(?:proj-|ant-|live-|test-)?[a-z0-9_-]{8,}",
            r"|gh[pousr]_[a-z0-9_]{8,}|github_pat_[a-z0-9_]{8,}|xox[baprs]-[a-z0-9-]{8,}",
            r"|akia[a-z0-9]{16}|eyJ[a-z0-9_-]{8,}\.[a-z0-9_-]{8,}\.[a-z0-9_-]{8,})",
            r"|-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----"
        ))
        .expect("credential value formats")
    });
    static BEARER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?i)(?-u:\b)bearer[ \t]+([^\s"'\x60<>]+)"#).expect("bearer value")
    });
    static ASSIGNMENT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r#"(?i)\b(?:api[_-]?key|token|password|secret|cookie)["']?[ \t]*[:=][ \t]*"#,
            r#"(?:"([a-z0-9._~+/=-]+)"|'([a-z0-9._~+/=-]+)')"#,
            r#"|[?&](?:api[_-]?key|token|password|secret|cookie)=([a-z0-9._~+/=-]+)"#,
            r#"(?:$|[\s"'&#])"#
        ))
        .expect("credential assignments")
    });

    peer_store::memory_markdown::credential_kind(value).is_some()
        || FORMATS.is_match(value)
        || BEARER
            .captures_iter(value)
            .any(|candidate| opaque_credential(&candidate[1]))
        || ASSIGNMENT.captures_iter(value).any(|candidate| {
            candidate
                .iter()
                .skip(1)
                .flatten()
                .any(|value| opaque_credential(value.as_str()))
        })
}

fn opaque_credential(value: &str) -> bool {
    if value.len() < 20
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._~+/=-".contains(&byte))
    {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if [
        "placeholder",
        "example",
        "dummy",
        "redacted",
        "your_",
        "changeme",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
    {
        return false;
    }
    let mut distinct = [false; 128];
    for byte in value.bytes() {
        distinct[usize::from(byte)] = true;
    }
    let digit_runs = value
        .split(|c: char| !c.is_ascii_digit())
        .filter(|run| !run.is_empty())
        .count();
    let symbols = value.bytes().filter(|byte| b"~-+/=".contains(byte)).count();
    let mixed_case = value.bytes().any(|byte| byte.is_ascii_uppercase())
        && value.bytes().any(|byte| byte.is_ascii_lowercase());
    // A single numeric suffix also occurs in versioned identifiers.
    distinct.into_iter().filter(|present| *present).count() >= 8
        && (digit_runs >= 2
            || value.bytes().all(|byte| byte.is_ascii_digit())
            || symbols >= 2 && (mixed_case || digit_runs > 0))
}

#[cfg(test)]
pub(crate) const ORDINARY_PATHS: &[&str] = &[
    "task-workspace",
    "task-workspace-panel-view.tsx",
    "apps/desktop/renderer/src/project-agent/task-workspace/TaskBranchLineage.tsx",
    "apps/desktop/renderer/src/project-agent/task-workspace-panel-view.tsx",
    "PeerAgent/task-440-handoff-card-upgrade",
    "disk-cache-reconciliation-store.rs",
    "mask-preview-controller-view.ts",
    "ask-gate-decision-panel.tsx",
    "desk-layout-configuration.json",
    "flask-session-middleware-auth.py",
];

#[cfg(test)]
pub(crate) const CREDENTIAL_VALUES: &[&str] = &[
    "sk-ant-a1b2c3d4e5f6g7h8",
    "sk-live-a1b2c3d4e5f6g7h8",
    "sk-test-a1b2c3d4e5f6g7h8",
    "sk-1234567890abcdef12345678",
    "OPENAI_API_KEY=sk-1234567890abcdef1234",
    r#""api_key":"sk-1234567890abcdef1234""#,
    "Bearer sk-1234567890abcdef1234",
    "foo-sk-1234567890",
    "sk-proj-a1b2c3d4e5f6g7h8",
    "ghp_a1b2c3d4e5f6g7h8",
    "github_pat_a1b2c3d4e5f6g7h8",
    "xoxb-a1b2c3d4e5f6g7h8",
    "AKIA1234567890ABCDEF",
    "eyJhbGciOiJI.alGciOiJI0F.zfgH0jK7lXy",
    "-----BEGIN OPENSSH PRIVATE KEY-----",
    "-----BEGIN PRIVATE KEY-----",
    "Authorization: Bearer 9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c",
    "Authorization: Bearer tok_live_8a9b0c1d2e3f4g5h",
    "password = 'r7X3sP5lN9fJ2hY6vK4d'",
    "https://service.invalid/?token=r7X3sP5lN9fJ2hY6vK4d&format=text",
    r#"{"api_key":"r7X3sP5lN9fJ2hY6vK4d"}"#,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_paths_do_not_start_a_key_inside_a_word() {
        for path in ORDINARY_PATHS {
            assert!(!contains_secret(path), "{path}");
            assert!(!contains_high_confidence_secret(path), "{path}");
        }
    }

    #[test]
    fn hard_rejection_requires_credential_values() {
        for text in [
            "Bearer Scope",
            "Bearer AuthorizationTokenForRequest",
            "Bearer AuthorizationTokenForRequest2026",
            "Bearer token",
            "Bearer <example-token>",
            "Bearer ${ACCESS_TOKEN}",
            "Bearer your_api_token_123456789",
            "token: string",
            "api_key: Option<String>",
            "password = req.body",
            "password = req.body.someLongPasswordField",
            "secret: true",
            "cookie: header",
            "token: 'dummy_token_123456789012345'",
            "grep 'Bearer ' docs",
            "grep 'api_key:' src/",
        ] {
            assert!(!contains_high_confidence_secret(text), "{text}");
        }
        for text in CREDENTIAL_VALUES {
            assert!(contains_high_confidence_secret(text));
        }
    }

    #[test]
    fn redaction_still_masks_credential_like_metadata() {
        for text in ["Bearer Scope", "token: string", "api_key: Option<String>"] {
            assert!(contains_secret(text));
        }
    }
}
