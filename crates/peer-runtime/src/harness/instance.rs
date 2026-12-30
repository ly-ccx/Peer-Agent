//! Host-side discovery, probing, and launch inputs for a frozen instance.
use super::{
    GenericAcpClientDriver, HarnessRole, RuntimeCatalog, RuntimeDenied, VERSION_PROBE_BUDGET,
    claude,
    cli_resolve::{self, ResolvedLaunch},
    codex,
    process::{CliEnvironment, ManagedCli},
};
use crate::manifest::{
    FrozenRuntimeInstance, InstanceStoreError, ManifestCatalog, contains_secret,
};
use peer_protocol::{
    runtime_harness::{
        ApprovalBridge, RuntimeAdmissionDiagnostic, RuntimeBinding, RuntimeCapabilities,
        RuntimeKind, RuntimeProbeResult, resolve_image_input_support,
    },
    runtime_manifest::*,
};
use std::{
    cmp::Ordering,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

// A rejection from a real session overrides a successful transport handshake.
// Pin to the exact account configuration. A targeted user probe can re-check it.
static AUTH_REJECTIONS: LazyLock<Mutex<std::collections::HashSet<String>>> =
    LazyLock::new(Default::default);
pub(super) fn auth_key(instance: &FrozenRuntimeInstance) -> Option<String> {
    if instance.kind() != RuntimeKind::Acp {
        return None;
    }
    peer_protocol::javascript_json_digest(&serde_json::json!(&instance.instance.settings)).ok()
}
pub(super) fn reject_account(key: Option<&str>, code: &&'static str) {
    if *code == "runtime_acp_auth_required"
        && let Some(key) = key
    {
        if let Ok(mut denied) = AUTH_REJECTIONS.lock() {
            denied.insert(key.to_owned());
        }
        invalidate_verified_admission_all();
    }
}
pub(super) fn recheck_account(instance: &FrozenRuntimeInstance) {
    if let Some(key) = auth_key(instance)
        && let Ok(mut denied) = AUTH_REJECTIONS.lock()
    {
        denied.remove(&key);
    }
    invalidate_verified_admission(instance);
}
fn rejected(instance: &FrozenRuntimeInstance) -> bool {
    auth_key(instance).is_some_and(|key| AUTH_REJECTIONS.lock().is_ok_and(|d| d.contains(&key)))
}

/// Short-TTL cache for verified direct runtime admissions (r45f Fix 16A).
/// Avoids re-spawning external CLI `--version` + ACP `initialize`/`session/new`
/// handshakes (2.5s–7.5s) on every `project.bot.submitInput` once an instance has
/// already passed live admission with the exact same settings and binary mtime.
const VERIFIED_ADMISSION_TTL: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Clone)]
struct CachedVerifiedAdmission {
    recorded_at: std::time::Instant,
    binary_stamp: Option<(String, Option<std::time::SystemTime>)>,
    probe_json: serde_json::Value,
}

static VERIFIED_ADMISSION_CACHE: LazyLock<Mutex<HashMap<String, CachedVerifiedAdmission>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn verified_admission_cache_key(instance: &FrozenRuntimeInstance) -> Option<String> {
    peer_protocol::javascript_json_digest(&serde_json::json!(&instance.instance.settings)).ok()
}

fn binary_stamp(path: Option<&str>) -> Option<(String, Option<std::time::SystemTime>)> {
    let p = path?.trim();
    if p.is_empty() {
        return None;
    }
    let mtime = std::fs::metadata(p).ok().and_then(|m| m.modified().ok());
    Some((p.to_owned(), mtime))
}

fn invalidate_verified_admission(instance: &FrozenRuntimeInstance) {
    if let Some(key) = verified_admission_cache_key(instance)
        && let Ok(mut cache) = VERIFIED_ADMISSION_CACHE.lock()
    {
        cache.remove(&key);
    }
}

fn invalidate_verified_admission_all() {
    if let Ok(mut cache) = VERIFIED_ADMISSION_CACHE.lock() {
        cache.clear();
    }
}

fn record_verified_admission(instance: &FrozenRuntimeInstance, probe: &RuntimeInstanceProbeResult) {
    if instance.kind() == RuntimeKind::Peer || !instance.instance.settings.enabled {
        return;
    }
    let Some(key) = verified_admission_cache_key(instance) else {
        return;
    };
    let Ok(probe_json) = serde_json::to_value(probe) else {
        return;
    };
    let stamp = binary_stamp(probe.resolved_path.as_deref());
    if let Ok(mut cache) = VERIFIED_ADMISSION_CACHE.lock() {
        cache.insert(
            key,
            CachedVerifiedAdmission {
                recorded_at: std::time::Instant::now(),
                binary_stamp: stamp,
                probe_json,
            },
        );
    }
}

fn try_cached_direct_admission(
    instance: &FrozenRuntimeInstance,
    binding: &RuntimeBinding,
) -> Option<Result<RuntimeInstanceProbeResult, RuntimeDenied>> {
    if instance.kind() == RuntimeKind::Peer
        || !instance.instance.settings.enabled
        || rejected(instance)
    {
        return None;
    }
    let key = verified_admission_cache_key(instance)?;
    let entry = VERIFIED_ADMISSION_CACHE.lock().ok()?.get(&key)?.clone();
    if entry.recorded_at.elapsed() > VERIFIED_ADMISSION_TTL {
        return None;
    }
    if let Some((ref path, prev_mtime)) = entry.binary_stamp {
        let cur_mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
        if cur_mtime != prev_mtime {
            return None;
        }
    }
    let mut probe: RuntimeInstanceProbeResult = serde_json::from_value(entry.probe_json).ok()?;
    // Reflect explicit process-local vision overrides (e.g. `record_image_input_support`).
    if let Some(img_ok) = cached_image_input_support(instance)
        && let Some(caps) = probe.observed.capabilities.as_mut()
    {
        caps.supports_image_input = Some(img_ok);
    }
    let mut admission_observation = probe.observed.clone();
    if let Some(model) = binding
        .model
        .as_ref()
        .and_then(|id| probe.routing_models.iter().find(|row| &row.id == id))
        && let Some(capabilities) = admission_observation.capabilities.as_mut()
    {
        capabilities
            .efforts
            .clone_from(&model.reasoning_effort_levels);
    }
    match RuntimeCatalog::admit_observed(binding, HarnessRole::Direct, Some(&admission_observation))
    {
        Ok(()) => Some(Ok(probe)),
        Err(_) => None,
    }
}
static IMAGE_INPUT_SUPPORT_CACHE: LazyLock<Mutex<HashMap<String, Option<bool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn image_support_cache_key(instance: &FrozenRuntimeInstance) -> String {
    let settings = &instance.instance.settings;
    format!(
        "{}:{}:{}:{}",
        settings.instance_id,
        settings.manifest_id,
        settings.binary_path.as_deref().unwrap_or(""),
        settings.launch_args.join("\u{1f}"),
    )
}

/// Return the last observed image-input support for this runtime instance in this process.
/// Returns `None` when not yet probed (or legacy ACP cache without vision metadata).
pub fn cached_image_input_support(instance: &FrozenRuntimeInstance) -> Option<bool> {
    let key = image_support_cache_key(instance);
    IMAGE_INPUT_SUPPORT_CACHE
        .lock()
        .ok()
        .and_then(|cache| cache.get(&key).copied().flatten())
}

/// Record an observed image-input capability for this runtime instance in this process.
pub fn record_image_input_support(instance: &FrozenRuntimeInstance, supported: Option<bool>) {
    let key = image_support_cache_key(instance);
    if let Ok(mut cache) = IMAGE_INPUT_SUPPORT_CACHE.lock() {
        cache.insert(key, supported);
    }
}

pub fn validate_binary_override(path: &Path) -> Result<(), InstanceStoreError> {
    cli_resolve::validate_override(path)
        .map(|_| ())
        .map_err(|_| InstanceStoreError::new("RUNTIME_INSTANCE_INVALID_BINARY"))
}

pub fn discovered_instances(snapshot: &RuntimeInstanceStoreSnapshot) -> Vec<RuntimeInstanceConfig> {
    ManifestCatalog::list()
        .filter(|manifest| !manifest.discovery.binary_names.is_empty())
        .filter(|manifest| !snapshot.dismissed_manifests.contains(&manifest.id))
        .map(|manifest| (manifest, crate::manifest::preset(manifest)))
        .filter(|(_, candidate)| {
            !snapshot
                .instances
                .iter()
                .any(|row| row.settings.instance_id == candidate.settings.instance_id)
        })
        .filter(|(manifest, _)| cli_resolve::discover(&manifest.discovery))
        .map(|(_, candidate)| candidate)
        .collect()
}

impl FrozenRuntimeInstance {
    pub fn manifest(&self) -> &'static RuntimeManifest {
        ManifestCatalog::get(&self.instance.settings.manifest_id).expect("validated instance")
    }

    pub fn kind(&self) -> RuntimeKind {
        self.manifest().kind()
    }
}

fn account_directory(
    explicit: Option<PathBuf>,
    inherited: Option<PathBuf>,
    native: Option<PathBuf>,
) -> Result<PathBuf, &'static str> {
    let required = explicit.is_some();
    let path = explicit
        .or(inherited)
        .or(native)
        .ok_or("runtime_config_dir_unavailable")?;
    if !path.is_absolute() || ((required || path.exists()) && !path.is_dir()) {
        return Err("runtime_config_dir_unavailable");
    }
    if path.is_dir() {
        path.canonicalize()
            .map_err(|_| "runtime_config_dir_unavailable")
    } else {
        Ok(path)
    }
}

pub(super) async fn resolve_instance(
    instance: &FrozenRuntimeInstance,
) -> Result<ResolvedLaunch, &'static str> {
    let mut launch = resolve_entry(instance).await?;
    let manifest = instance.manifest();
    let entry = launch_executable(&launch).to_owned();
    super::dependencies::bind(&manifest.id, &entry, &mut launch).await?;
    Ok(launch)
}
async fn resolve_entry(instance: &FrozenRuntimeInstance) -> Result<ResolvedLaunch, &'static str> {
    let settings = &instance.instance.settings;
    let manifest = instance.manifest();
    crate::manifest::validate_settings(settings).map_err(|error| error.code)?;
    let binary_path = settings.binary_path.as_deref().map(PathBuf::from);
    let mut launch = cli_resolve::resolve_spec(&manifest.discovery, binary_path).await?;
    let auth = manifest
        .auth_modes
        .iter()
        .find(|mode| mode.id == settings.auth_mode)
        .ok_or("runtime_auth_mode_unsupported")?;
    if auth.id == RuntimeAuthMode::Byos
        && let Some(name) = &auth.config_dir_env
    {
        let configured = settings.config_dir.as_deref().map(PathBuf::from);
        let inherited = std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute());
        let native = auth
            .default_config_dir
            .as_deref()
            .and_then(|dir| dir.strip_prefix("~/"))
            .and_then(|dir| std::env::home_dir().map(|home| home.join(dir)));
        let path = account_directory(configured, inherited, native)?;
        launch.config_override = Some((name.clone(), path));
    }
    Ok(launch)
}

/// Only an explicit negative from the frozen BYOS account can reject a turn.
/// Transport errors, timeouts and unsupported products remain unknown.
pub async fn requires_login(instance: &FrozenRuntimeInstance) -> bool {
    if rejected(instance) {
        return true;
    }
    if instance.instance.settings.auth_mode != RuntimeAuthMode::Byos
        || instance
            .manifest()
            .auth_actions
            .as_ref()
            .is_none_or(|a| a.status_command.is_empty())
    {
        return false;
    }
    let Ok(dir) = tempfile::tempdir() else {
        return false;
    };
    let Ok(launch) = resolve_instance(instance).await else {
        return false;
    };
    account_status(instance, &launch, dir.path()).await == Ok("auth_required")
}

async fn account_status(
    instance: &FrozenRuntimeInstance,
    launch: &ResolvedLaunch,
    dir: &Path,
) -> Result<&'static str, &'static str> {
    let manifest = instance.manifest();
    let Some((_, args)) = manifest
        .auth_actions
        .as_ref()
        .and_then(|a| a.status_command.split_first())
    else {
        return Ok("unknown");
    };
    if instance.kind() == RuntimeKind::Acp {
        let binary = launch_executable(launch)
            .file_stem()
            .and_then(|v| v.to_str());
        if !instance.instance.settings.launch_args.is_empty()
            || !matches!(
                (manifest.id.as_str(), binary),
                ("cursor_agent", Some("cursor-agent" | "agent")) | ("antigravity_acp", Some("agy"))
            )
        {
            return Ok("unknown");
        }
    }
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    if manifest.id == "cursor_agent" {
        let (success, bytes) = ManagedCli::collect_status(
            launch,
            &["status", "--format", "json"],
            dir,
            VERSION_PROBE_BUDGET,
            8192,
            "runtime_auth_invalid",
            CliEnvironment::Account,
        )
        .await?;
        let text = std::str::from_utf8(&bytes).unwrap_or("").trim();
        if success && text.starts_with('{') {
            return cursor_json(&bytes).ok_or("runtime_auth_status_unrecognized");
        }
        if success && !text.is_empty() {
            let state = acp_status("cursor_agent", true, &bytes);
            return (state != "unknown")
                .then_some(state)
                .ok_or("runtime_auth_status_unrecognized");
        }
        let lower = text.to_ascii_lowercase();
        if !lower.contains("--format")
            || ![
                "unknown option",
                "unexpected argument",
                "unrecognized option",
                "unknown flag",
                "invalid option",
            ]
            .iter()
            .any(|s| lower.contains(s))
        {
            return Err("runtime_auth_status_unrecognized");
        }
    }
    let (success, bytes) = ManagedCli::collect_status(
        launch,
        &args,
        dir,
        VERSION_PROBE_BUDGET,
        8192,
        "runtime_auth_invalid",
        CliEnvironment::Account,
    )
    .await?;
    let state = if instance.kind() == RuntimeKind::Acp {
        acp_status(&manifest.id, success, &bytes)
    } else {
        status_auth(instance.kind(), success, &bytes)
    };
    if state == "unknown" {
        Err("runtime_auth_status_unrecognized")
    } else {
        Ok(state)
    }
}

fn cursor_json(bytes: &[u8]) -> Option<&'static str> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Status {
        is_authenticated: Option<bool>,
        status: Option<String>,
    }
    let v: Status = serde_json::from_slice(bytes).ok()?;
    let state = match v.status.as_deref() {
        Some("authenticated") => Some(true),
        Some("unauthenticated" | "not_authenticated" | "logged_out" | "expired") => Some(false),
        Some(_) => return None,
        None => None,
    };
    if matches!((v.is_authenticated,state),(Some(a),Some(b)) if a!=b) {
        return None;
    }
    Some(if v.is_authenticated.or(state)? {
        "authenticated"
    } else {
        "auth_required"
    })
}
fn acp_status(id: &str, success: bool, bytes: &[u8]) -> &'static str {
    let Ok(raw) = std::str::from_utf8(bytes) else {
        return "unknown";
    };
    let ansi = regex::Regex::new(r"\x1b\[[0-9;]*m").expect("static ANSI pattern");
    let cleaned = ansi.replace_all(raw, "");
    let text = cleaned.trim();
    if id == "cursor_agent" && success {
        let mut lines = text.lines().map(str::trim).filter(|s| !s.is_empty());
        let first = lines
            .next()
            .unwrap_or_default()
            .trim_start_matches(['✓', '✔'])
            .trim();
        if first == "Not logged in" {
            return "auth_required";
        }
        if first.strip_prefix("Logged in as ").is_some_and(|label| {
            !label.is_empty()
                && label.len() <= 256
                && label
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "@._+-:".contains(c))
        }) && lines.all(|l| l.starts_with("Team:") || l.starts_with("Session key:"))
        {
            return "authenticated";
        }
        return "unknown";
    }
    if text.chars().any(char::is_control) {
        return "unknown";
    }
    match (id, success, text) {
        ("antigravity_acp", false, "Error: not signed in; run 'agy login' to sign in") => {
            "auth_required"
        }

        ("antigravity_acp", true, t)
            if t.strip_prefix("Signed in as ").is_some_and(account_label) =>
        {
            "authenticated"
        }
        _ => "unknown",
    }
}
fn account_label(label: &str) -> bool {
    label
        .split_once('@')
        .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'))
        && !label.contains(char::is_whitespace)
}

#[test]
fn acp_account_samples() {
    for (id, success, bytes, state) in [
        ("cursor_agent", true, "Not logged in", "auth_required"),
        (
            "cursor_agent",
            true,
            "\x1b[32mLogged in as a@b.test\x1b[0m",
            "authenticated",
        ),
        ("cursor_agent", false, "Logged in as a@b.test", "unknown"),
        (
            "antigravity_acp",
            false,
            "Error: not signed in; run 'agy login' to sign in",
            "auth_required",
        ),
        (
            "antigravity_acp",
            true,
            "Signed in as a@b.test",
            "authenticated",
        ),
        (
            "antigravity_acp",
            true,
            "Error: not signed in; run 'agy login' to sign in",
            "unknown",
        ),
        (
            "antigravity_acp",
            true,
            "Signed in as a@b.test\nError",
            "unknown",
        ),
    ] {
        assert_eq!(acp_status(id, success, bytes.as_bytes()), state);
    }
}

/// Only the interactive local host may open a terminal. Never accept command strings from RPC.
pub async fn login_plan(
    instance: &FrozenRuntimeInstance,
) -> Result<serde_json::Value, &'static str> {
    let actions = instance
        .manifest()
        .auth_actions
        .as_ref()
        .ok_or("runtime_login_unsupported")?;
    let (native, args) = actions
        .login_command
        .split_first()
        .ok_or("runtime_login_unsupported")?;
    let launch = resolve_instance(instance).await?;
    let mut argv = Vec::new();
    let program = if native == "pi" {
        let cli = launch
            .pi_command
            .as_ref()
            .ok_or("runtime_missing_companion_cli")?;
        let main = super::dependencies::pi_launch(cli).await?;
        #[cfg(windows)]
        if let Some(script) = main.script {
            argv.push(script.to_string_lossy().into_owned());
        }
        main.program
    } else if native == "agy" {
        if launch_executable(&launch)
            .file_stem()
            .is_some_and(|v| v == "agy")
        {
            launch.program
        } else {
            cli_resolve::locate_host_tool(native).ok_or("runtime_missing_companion_cli")?
        }
    } else {
        #[cfg(windows)]
        if let Some(script) = launch.script {
            argv.push(script.to_string_lossy().into_owned());
        }
        #[cfg(unix)]
        if let Some(path) = instance
            .instance
            .settings
            .binary_path
            .as_deref()
            .map(PathBuf::from)
            && path.is_absolute()
            && path.canonicalize().is_ok_and(|p| p == launch.program)
        {
            path
        } else {
            launch.program
        }
        #[cfg(windows)]
        {
            launch.program
        }
    };
    argv.extend_from_slice(args);
    let mut env = std::collections::BTreeMap::new();
    if let Some((name, path)) = launch.config_override {
        if actions.config_dir_env.as_ref() != Some(&name) {
            return Err("runtime_login_config_mismatch");
        }
        env.insert(name, path);
    } else if let Some(dir) = &instance.instance.settings.config_dir {
        let key = actions
            .config_dir_env
            .clone()
            .ok_or("runtime_login_config_unsupported")?;
        env.insert(key, PathBuf::from(dir));
    }
    Ok(
        serde_json::json!({"program":program,"args":argv,"env":env,"interactiveHint":actions.interactive_hint,"effect":"not_dispatched"}),
    )
}

/// A Codex launch observed and admitted through the same frozen instance.
pub struct AdmittedCodexLaunch(pub(super) ResolvedLaunch, pub(super) bool);

pub async fn admit_codex_instance(
    instance: &FrozenRuntimeInstance,
    binding: &RuntimeBinding,
) -> Result<AdmittedCodexLaunch, RuntimeDenied> {
    let (probe, admission, launch) = observe_instance(instance, Some(binding), true).await;
    admission?;
    let fast = binding.fast_mode == Some(true)
        && probe
            .routing_models
            .iter()
            .any(|m| m.supports_fast_mode && Some(&m.id) == binding.model.as_ref());
    launch
        .map(|launch| AdmittedCodexLaunch(launch, fast))
        .ok_or(RuntimeDenied {
            code: "runtime_instance_manifest_mismatch",
            role: HarnessRole::Direct,
            kind: instance.kind(),
            version: probe.observed.version,
            blockers: vec![],
        })
}

pub async fn admit_claude_instance(
    instance: &FrozenRuntimeInstance,
    binding: &RuntimeBinding,
) -> Result<claude::AdmittedClaudeLaunch, RuntimeDenied> {
    let mismatch = || RuntimeDenied {
        code: "runtime_instance_manifest_mismatch",
        role: HarnessRole::Direct,
        kind: instance.kind(),
        version: None,
        blockers: vec![],
    };
    if instance.kind() != RuntimeKind::ClaudeCode || binding.kind != RuntimeKind::ClaudeCode {
        return Err(mismatch());
    }
    let (_, admission, launch) = observe_instance(instance, Some(binding), true).await;
    admission?;
    launch
        .map(claude::AdmittedClaudeLaunch::new)
        .ok_or_else(mismatch)
}

pub async fn admit_acp_instance(
    instance: &FrozenRuntimeInstance,
    binding: &RuntimeBinding,
) -> Result<(), RuntimeDenied> {
    let (_, admission, _) = observe_instance(instance, Some(binding), true).await;
    admission
}

pub async fn admit_direct_instance(
    instance: &FrozenRuntimeInstance,
    binding: &RuntimeBinding,
) -> Result<(), RuntimeDenied> {
    if let Some(cached) = try_cached_direct_admission(instance, binding) {
        return cached.map(|_| ());
    }
    let (_, admission, _) = observe_instance(instance, Some(binding), true).await;
    admission
}

pub async fn admit_direct_instance_with_probe(
    instance: &FrozenRuntimeInstance,
    binding: &RuntimeBinding,
) -> Result<RuntimeInstanceProbeResult, RuntimeDenied> {
    if let Some(cached) = try_cached_direct_admission(instance, binding) {
        return cached;
    }
    let (probe, admission, _) = observe_instance(instance, Some(binding), true).await;
    admission?;
    Ok(probe)
}

pub async fn probe_instance(instance: &FrozenRuntimeInstance) -> RuntimeInstanceProbeResult {
    observe_instance(instance, None, true).await.0
}

pub async fn admit_worker_instance(
    instance: &FrozenRuntimeInstance,
    binding: &RuntimeBinding,
    _permissions: super::RuntimePermissionTranslator,
) -> Result<(), RuntimeDenied> {
    let denied = |code, capability, reason| RuntimeDenied {
        code,
        role: HarnessRole::Worker,
        kind: instance.kind(),
        version: None,
        blockers: vec![RuntimeAdmissionDiagnostic {
            code: code.to_owned(),
            missing_capability: capability,
            reason,
        }],
    };
    if !instance.manifest().capabilities.worker_episode {
        return Err(denied(
            "runtime_worker_episode_unavailable",
            "worker_episode".into(),
            "The runtime manifest has no Worker episode capability.".into(),
        ));
    }
    if instance.kind() == RuntimeKind::Peer {
        return RuntimeCatalog::admit(binding, HarnessRole::Worker).await;
    }
    if !instance.manifest().capabilities.approval_bridge {
        return Err(denied(
            "runtime_worker_permission_unverified",
            "approval_bridge".into(),
            "Worker effects require a verified host approval callback.".into(),
        ));
    }
    let (probe, direct, _) = observe_instance(instance, Some(binding), true).await;
    direct.map_err(|mut denial| {
        denial.role = HarnessRole::Worker;
        denial
    })?;
    if !probe
        .observed
        .capabilities
        .as_ref()
        .is_some_and(|caps| worker_permission_ready(instance.manifest(), caps))
    {
        return Err(denied(
            "runtime_worker_permission_unverified",
            "approval_bridge".into(),
            "The installed driver failed the Worker permission and stop probe.".into(),
        ));
    }
    Ok(())
}

pub(super) async fn probe_discovered(
    instance: &FrozenRuntimeInstance,
) -> RuntimeInstanceProbeResult {
    observe_instance(instance, None, false).await.0
}

async fn observe_instance(
    instance: &FrozenRuntimeInstance,
    binding: Option<&RuntimeBinding>,
    account_authorized: bool,
) -> (
    RuntimeInstanceProbeResult,
    Result<(), RuntimeDenied>,
    Option<ResolvedLaunch>,
) {
    // Keep the provider probe outside the nested task-local and worker
    // futures. They may run on a 1 MiB desktop transport thread.
    super::probe_trace::observe(Box::pin(observe_stages(
        instance,
        binding,
        account_authorized,
    )))
    .await
}
async fn observe_stages(
    instance: &FrozenRuntimeInstance,
    binding: Option<&RuntimeBinding>,
    account_authorized: bool,
) -> (
    RuntimeInstanceProbeResult,
    Result<(), RuntimeDenied>,
    Option<ResolvedLaunch>,
) {
    use super::probe_trace::{current, stage};
    let started = std::time::Instant::now();
    let manifest = instance.manifest();
    let kind = instance.kind();
    let mut observed = match kind {
        RuntimeKind::Peer => super::PeerBuiltinHarness::probe(),
        _ => RuntimeProbeResult {
            kind,
            instance_id: String::new(),
            version: None,
            protocol: None,
            capabilities: None,
            diagnostic: None,
            admission_blockers: vec![],
        },
    };
    observed.instance_id = instance.instance.settings.instance_id.clone();
    let mut auth_state = if kind == RuntimeKind::Peer {
        "not_applicable"
    } else {
        "unknown"
    };
    let mut status_diagnostic = None;
    let mut raw_model_count = None;
    let mut installation_path = None;
    let mut effective_config_dir = None;
    let mut config_dir_source = None;
    let mut routing_models = vec![];
    let outcome = async {
        if !instance.instance.settings.enabled {
            return Err("runtime_instance_disabled");
        }
        if kind == RuntimeKind::Peer {
            return Ok(None);
        }
        let dir = tempfile::tempdir().map_err(|_| "runtime_probe_directory")?;
        let mut launch = if account_authorized {
            resolve_entry(instance).await?
        } else {
            // Silent discovery resolves only the manifest binary. Do not even
            // inspect the account directory before the user saves an instance.
            cli_resolve::resolve_spec(
                &manifest.discovery,
                instance
                    .instance
                    .settings
                    .binary_path
                    .as_deref()
                    .map(PathBuf::from),
            )
            .await?
        };
        let entry = launch_executable(&launch).to_owned();
        if manifest.id == "pi" {
            observed.version = super::dependencies::adapter_version(&entry);
        }
        if account_authorized || manifest.id == "omp" {
            super::dependencies::bind(&manifest.id, &entry, &mut launch).await?;
        }
        if account_authorized
            && manifest.id == "antigravity_acp"
            && entry.file_stem().is_none_or(|v| v != "agy")
            && cli_resolve::locate_host_tool("agy").is_none()
        {
            status_diagnostic = Some("runtime_missing_companion_cli".to_owned());
        }
        let executable_path = launch_executable(&launch);
        if let Some((key, path)) = &launch.config_override
            && let Some(dir) = path.to_str().filter(|dir| !contains_secret(dir))
        {
            effective_config_dir = Some(dir.to_owned());
            config_dir_source = Some(
                if instance.instance.settings.config_dir.is_some() {
                    "instance"
                } else if std::env::var_os(key).is_some_and(|v| Path::new(&v).is_absolute()) {
                    "environment"
                } else {
                    "default"
                }
                .to_owned(),
            );
        }
        installation_path = executable_path
            .to_str()
            .filter(|path| !contains_secret(path))
            .map(str::to_owned);
        if account_authorized
            && binding.is_none()
            && instance.instance.settings.auth_mode == RuntimeAuthMode::Byos
        {
            stage("account_status");
            match account_status(instance, &launch, dir.path()).await {
                Ok(state) => auth_state = state,
                Err("runtime_stop_unconfirmed") => return Err("runtime_stop_unconfirmed"),
                Err(code) => status_diagnostic = Some(code.to_owned()),
            }
        }
        stage("version");
        let probed = probe_version(
            manifest,
            &launch,
            dir.path(),
            &instance.instance.settings.launch_args,
        )
        .await;
        // ACP engines such as Google Antigravity print a build banner instead of
        // a semver, and a cold interpreter can outlast a short `--version` budget.
        // Those two failures must not skip the real initialize handshake.
        let soft_version_failure = probed
            .as_ref()
            .err()
            .copied()
            .filter(|code| kind == RuntimeKind::Acp && acp_soft_version_error(code));
        if let Err(code) = &probed
            && soft_version_failure.is_none()
        {
            return Err(*code);
        }
        if let Ok(version) = &probed {
            observed.version = Some(version.clone());
        }
        if !account_authorized {
            if kind == RuntimeKind::Codex {
                codex::schema(&launch, dir.path()).await?;
            }
            return Err("runtime_account_unverified");
        }
        if kind == RuntimeKind::Acp {
            let args = acp_args(instance, &launch);
            stage("acp_initialize");
            let mut client = GenericAcpClientDriver::connect(
                manifest,
                &launch,
                &args,
                dir.path(),
                instance.instance.settings.auth_mode != RuntimeAuthMode::Byos,
            )
            .await?;
            let version =
                acp_release_after_probe(manifest, probed, executable_path, client.agent_version());
            let version = match version {
                Ok(version) => version,
                Err(error) => {
                    let _ = client.stop().await;
                    return Err(error);
                }
            };
            observed.version = Some(version.clone());
            let admission = acp_policy_admitted(manifest, &client, &version);
            let verified = admission.is_ok();
            observed.protocol = Some("acp_stdio".into());
            let mut capabilities = client.capabilities(manifest, verified);
            if verified && manifest.capabilities.model_catalog {
                let preferred = binding.and_then(|row| row.model.as_deref());
                stage("acp_session_new");
                match client.probe_catalog(preferred).await {
                    super::acp::AcpCatalogProbe::Ready(catalog) => {
                        raw_model_count = Some(catalog.raw_count);
                        capabilities.models = catalog
                            .models
                            .into_iter()
                            .filter(|model| safe_catalog_id(model))
                            .collect();
                        capabilities.efforts = catalog
                            .efforts
                            .into_iter()
                            .filter(|effort| safe_effort_id(effort))
                            .collect();
                        let default_effort = catalog.default_effort.filter(|effort| {
                            safe_effort_id(effort)
                                && capabilities.efforts.iter().any(|level| level == effort)
                        });
                        routing_models = catalog
                            .routing_models
                            .into_iter()
                            .filter(|model| safe_catalog_id(&model.id))
                            .map(|mut model| {
                                model.family.clone_from(&manifest.id);
                                model
                                    .reasoning_effort_levels
                                    .retain(|effort| safe_effort_id(effort));
                                model.default_reasoning_effort.clone_from(&default_effort);
                                model
                            })
                            .collect();
                    }
                    // Sign-in and transport failures are not an empty catalog.
                    super::acp::AcpCatalogProbe::AuthRequired => {
                        observed.capabilities = Some(capabilities);
                        stage("cleanup");
                        client.stop().await?;
                        stage("acp_session_new");
                        return Err("runtime_acp_auth_required");
                    }
                    super::acp::AcpCatalogProbe::Failed(code) => {
                        observed.capabilities = Some(capabilities);
                        stage("cleanup");
                        client.stop().await?;
                        stage("acp_session_new");
                        return Err(code);
                    }
                }
            }
            observed.capabilities = Some(capabilities);
            stage("cleanup");
            client.stop().await?;
            stage("admission");
            admission?;
            return Ok(None);
        }
        stage("handshake");
        let version = probed?;
        match kind {
            RuntimeKind::ClaudeCode => {
                claude::verify_version(&version)?;
                routing_models = claude::handshake(&launch, dir.path()).await?;
                observed.protocol = Some("claude_stream_json".into());
                let mut capabilities = claude::capabilities();
                capabilities.models = routing_models.iter().map(|row| row.id.clone()).collect();
                observed.capabilities = Some(capabilities);
            }
            RuntimeKind::Codex => {
                let (catalog, mut capabilities) = codex::inspect(&launch, dir.path()).await?;
                routing_models = catalog
                    .routing_models
                    .into_iter()
                    .filter(|model| safe_catalog_id(&model.id))
                    .map(|mut model| {
                        model
                            .reasoning_effort_levels
                            .retain(|effort| safe_effort_id(effort));
                        model.default_reasoning_effort = model
                            .default_reasoning_effort
                            .filter(|effort| safe_effort_id(effort));
                        model
                    })
                    .collect();
                capabilities.models = catalog
                    .models
                    .into_iter()
                    .filter(|model| safe_catalog_id(model))
                    .collect();
                capabilities.efforts = catalog
                    .shared_efforts
                    .into_iter()
                    .filter(|effort| safe_effort_id(effort))
                    .collect();
                observed.protocol = Some("codex_app_server".into());
                observed.capabilities = Some(capabilities);
            }
            _ => return Err("runtime_execution_driver_pending"),
        }
        Ok(Some(launch))
    }
    .await;
    let mut failure_stage = outcome.as_ref().err().map(|code| match *code {
        "runtime_stop_unconfirmed" => "cleanup",
        "runtime_missing_interpreter_bun" | "runtime_interpreter_or_command_missing" => {
            "interpreter"
        }
        "runtime_account_unverified" => "account_status",
        _ => current(),
    });
    stage("admission");
    observed.diagnostic = outcome.as_ref().err().map(|code| (*code).to_owned());
    let default_binding = RuntimeBinding {
        kind,
        acp_product_id: (kind == RuntimeKind::Acp).then(|| manifest.id.clone()),
        instance_id: (kind == RuntimeKind::Acp)
            .then(|| instance.instance.settings.instance_id.clone()),
        ..RuntimeBinding::default()
    };
    let denied = account_authorized && (auth_state == "auth_required" || rejected(instance));
    if denied && outcome.is_ok() {
        failure_stage = Some("account_status");
        auth_state = "auth_required";
        observed.diagnostic = Some(
            if kind == RuntimeKind::Acp {
                "runtime_acp_auth_required"
            } else {
                "runtime_auth_required"
            }
            .into(),
        );
    }
    let admission = match &outcome {
        Ok(_) if denied => Err(RuntimeDenied {
            code: if kind == RuntimeKind::Acp {
                "runtime_acp_auth_required"
            } else {
                "runtime_auth_required"
            },
            role: HarnessRole::Direct,
            kind,
            version: observed.version.clone(),
            blockers: vec![],
        }),
        Err(code) => Err(RuntimeDenied {
            code,
            role: HarnessRole::Direct,
            kind,
            version: observed.version.clone(),
            blockers: vec![],
        }),
        Ok(_) => {
            let binding = binding.unwrap_or(&default_binding);
            let mut admission_observation = observed.clone();
            if let Some(model) = binding
                .model
                .as_ref()
                .and_then(|id| routing_models.iter().find(|row| &row.id == id))
                && let Some(capabilities) = admission_observation.capabilities.as_mut()
            {
                capabilities
                    .efforts
                    .clone_from(&model.reasoning_effort_levels);
            }
            RuntimeCatalog::admit_observed(
                binding,
                HarnessRole::Direct,
                Some(&admission_observation),
            )
        }
    };
    if let Err(denial) = &admission {
        observed.admission_blockers.clone_from(&denial.blockers);
    }
    if observed.capabilities.is_some() || !routing_models.is_empty() {
        let resolved =
            resolve_image_input_support(kind, observed.capabilities.as_ref(), &routing_models);
        record_image_input_support(instance, resolved);
    }
    if observed.diagnostic.as_deref() == Some("runtime_acp_auth_required") {
        auth_state = "auth_required";
    }
    let missing = observed.diagnostic.as_deref() == Some("runtime_not_installed");
    let installed = kind == RuntimeKind::Peer || installation_path.is_some();
    let protocol = if outcome.is_ok() {
        "passed"
    } else if !installed {
        "unprobed"
    } else {
        "failed"
    };
    let ready = admission.is_ok()
        && protocol == "passed"
        && matches!(
            auth_state,
            "authenticated" | "not_applicable" | "anonymous_allowed"
        );
    let models = observed
        .capabilities
        .as_ref()
        .is_some_and(|c| !c.models.is_empty())
        || !routing_models.is_empty();
    let connected = account_authorized
        && installed
        && protocol == "passed"
        && admission.is_ok()
        && auth_state == "unknown"
        && kind == RuntimeKind::Acp
        && instance.instance.settings.auth_mode == RuntimeAuthMode::Byos;
    if admission.is_err() && failure_stage.is_none() {
        failure_stage = Some("admission");
    }
    let mut result = RuntimeInstanceProbeResult {
        failure_stage: None,
        stage_elapsed_ms: Default::default(),
        stage_exit_codes: Default::default(),
        companion_version: None,
        configured: account_authorized,
        status_diagnostic,
        raw_model_count,
        visible_model_count: raw_model_count
            .map(|_| observed.capabilities.as_ref().map_or(0, |c| c.models.len())),
        display_path: installation_path.as_ref().map(|resolved| {
            instance
                .instance
                .settings
                .binary_path
                .as_ref()
                .filter(|p| !contains_secret(p))
                .unwrap_or(resolved)
                .clone()
        }),
        effective_config_dir,
        config_dir_source,
        resolved_path: installation_path.clone(),
        install_state: if missing {
            "uninstalled"
        } else if installed {
            "installed"
        } else {
            "broken"
        }
        .into(),
        protocol_state: protocol.into(),
        auth_state: auth_state.into(),
        catalog_source: if !models {
            "empty"
        } else if ready {
            "live_verified"
        } else {
            "cli_reported_unverified"
        }
        .into(),
        state: if missing {
            "uninstalled"
        } else if observed.diagnostic.as_deref() == Some("runtime_account_unverified") {
            "unconfigured"
        } else if connected {
            "connected"
        } else if auth_state == "auth_required"
            && (outcome.is_ok()
                || observed.diagnostic.as_deref() == Some("runtime_acp_auth_required"))
        {
            "auth_required"
        } else if ready {
            "ready"
        } else {
            "error"
        }
        .into(),
        observed,
        manifest_id: manifest.id.clone(),
        transport: manifest.transport,
        installation_path,
        elapsed_ms: Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
        admitted: admission.is_ok(),
        admission_code: admission.as_ref().err().map(|denial| denial.code.into()),
        routing_models,
    };
    super::probe_trace::finish(&mut result, failure_stage);
    if account_authorized && admission.is_ok() && !denied {
        record_verified_admission(instance, &result);
    }
    (result, admission, outcome.ok().flatten())
}

fn status_auth(kind: RuntimeKind, success: bool, bytes: &[u8]) -> &'static str {
    match kind {
        RuntimeKind::ClaudeCode => match serde_json::from_slice::<serde_json::Value>(bytes)
            .ok()
            .and_then(|v| v["loggedIn"].as_bool())
        {
            Some(true) if success => "authenticated",
            Some(false) => "auth_required",
            _ => "unknown",
        },
        RuntimeKind::Codex => match std::str::from_utf8(bytes).map(str::trim) {
            Ok(text)
                if success && (text == "Logged in" || text.starts_with("Logged in using ")) =>
            {
                "authenticated"
            }
            Ok("Not logged in") if !success => "auth_required",
            _ => "unknown",
        },
        _ => "unknown",
    }
}

#[test]
fn auth_requires_positive_evidence() {
    assert_eq!(
        status_auth(
            RuntimeKind::ClaudeCode,
            false,
            br#"{"loggedIn":false,"models":[1,2,3,4,5]}"#
        ),
        "auth_required"
    );
    assert_eq!(
        status_auth(RuntimeKind::ClaudeCode, true, br#"{"models":[1,2,3,4,5]}"#),
        "unknown"
    );
    assert_eq!(
        status_auth(RuntimeKind::Codex, true, b"Logged in using ChatGPT"),
        "authenticated"
    );
}

pub(super) fn bounded_release(reported: &str) -> Option<String> {
    let token = reported.split_whitespace().next()?;
    let token = token.strip_prefix('v').unwrap_or(token);
    (token.len() <= 48
        && token.contains('.')
        && !contains_secret(token)
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-+".contains(&byte)))
    .then(|| token.to_owned())
}

fn installed_release_version(program: &Path, manifest_id: &str) -> Option<String> {
    let mut dir = program.parent()?;
    for _ in 0..8 {
        if let Some(version) = marker_release(&dir.join(".peer-installed.json"), manifest_id) {
            return Some(version);
        }
        dir = dir.parent()?;
    }
    None
}

fn marker_release(path: &Path, manifest_id: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    if value.get("manifestId").and_then(|item| item.as_str()) != Some(manifest_id) {
        return None;
    }
    bounded_release(value.get("version").and_then(|item| item.as_str())?)
}

fn managed_manifest_version(manifest: &RuntimeManifest) -> Option<String> {
    bounded_release(manifest.managed_install.as_ref()?.version.as_deref()?)
}

pub(super) fn acp_args<'a>(
    instance: &'a FrozenRuntimeInstance,
    launch: &ResolvedLaunch,
) -> Vec<&'a str> {
    let custom = &instance.instance.settings.launch_args;
    if !custom.is_empty() {
        return custom.iter().map(String::as_str).collect();
    }
    let discovery = &instance.manifest().discovery;
    if let Some(args) = binary_acp_args_for(discovery, launch_executable(launch)) {
        return args.iter().map(String::as_str).collect();
    }
    discovery
        .default_acp_args
        .iter()
        .map(String::as_str)
        .collect()
}

fn launch_executable(launch: &ResolvedLaunch) -> &Path {
    #[cfg(windows)]
    {
        launch.script.as_deref().unwrap_or(launch.program.as_path())
    }
    #[cfg(not(windows))]
    {
        launch.program.as_path()
    }
}

/// Exact lowercase file name, then the name without `.exe` / `.cmd` / `.bat`.
/// Other suffixes, including `.par`, stay part of the lookup key.
fn binary_acp_args_for<'a>(
    discovery: &'a RuntimeDiscoverySpec,
    executable: &Path,
) -> Option<&'a [String]> {
    let exact = executable
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let stripped = [".exe", ".cmd", ".bat"].into_iter().find_map(|suffix| {
        let name = exact.strip_suffix(suffix)?;
        (!name.is_empty()).then(|| name.to_owned())
    });
    discovery
        .binary_acp_args
        .get(&exact)
        .or_else(|| {
            stripped
                .as_deref()
                .and_then(|name| discovery.binary_acp_args.get(name))
        })
        .map(Vec::as_slice)
}

/// `--version` may be a banner or may outlast the probe budget. Either one still
/// allows the initialize handshake to supply a release.
pub(super) fn acp_soft_version_error(code: &str) -> bool {
    matches!(code, "runtime_invalid_version" | "runtime_probe_timeout")
}

/// Same release resolution for a settings probe and a live [`super::AcpLease`].
pub(super) fn acp_release_after_probe(
    manifest: &RuntimeManifest,
    probed: Result<String, &'static str>,
    executable: &Path,
    agent_version: Option<String>,
) -> Result<String, &'static str> {
    match probed {
        Ok(version) => Ok(version),
        Err(code) if acp_soft_version_error(code) => agent_version
            .or_else(|| installed_release_version(executable, &manifest.id))
            .or_else(|| managed_manifest_version(manifest))
            .ok_or(code),
        Err(code) => Err(code),
    }
}

/// Standard ACP admission shared by observation and session acquire.
///
/// A manifest without `acpPolicy` is admitted after `initialize` when it declares
/// direct chat and mid-turn cancel. A manifest with `acpPolicy` is admitted when
/// the resolved release, and any SemVer the agent actually reports, are at or
/// above `verifiedVersion`.
pub(super) fn acp_policy_admitted(
    manifest: &RuntimeManifest,
    driver: &GenericAcpClientDriver,
    version: &str,
) -> Result<(), &'static str> {
    acp_release_admitted(manifest, version, driver.agent_version().as_deref())
}

fn acp_release_admitted(
    manifest: &RuntimeManifest,
    version: &str,
    agent_version: Option<&str>,
) -> Result<(), &'static str> {
    if manifest.transport != RuntimeTransport::AcpStdio
        || !manifest.capabilities.direct_chat
        || !manifest.capabilities.mid_turn_cancel
    {
        return Err("runtime_acp_policy_unverified");
    }
    let Some(policy) = manifest.acp_policy.as_ref() else {
        return Ok(());
    };
    if !version_at_least(version, &policy.verified_version) {
        return Err("runtime_version_unsupported");
    }
    if let Some(reported) = agent_version.filter(|reported| semver_parts(reported).is_some())
        && !version_at_least(reported, &policy.verified_version)
    {
        return Err("runtime_version_unsupported");
    }
    Ok(())
}

/// Worker dispatch still requires the manifest bridge and the observed callback.
pub(super) fn worker_permission_ready(
    manifest: &RuntimeManifest,
    caps: &RuntimeCapabilities,
) -> bool {
    manifest.capabilities.approval_bridge
        && caps.supports_approval_bridge == ApprovalBridge::Callback
        && caps.supports_process_tree_containment
        && caps.supports_cancel
}

/// Numeric SemVer precedence. Build metadata is ignored. Pre-release is lower
/// than its release. This is not a string comparison (`2.10.0` is above `2.4.5`).
pub(super) fn version_at_least(version: &str, floor: &str) -> bool {
    let Some(version) = semver_parts(version) else {
        return false;
    };
    let Some(floor) = semver_parts(floor) else {
        return false;
    };
    match (version.major, version.minor, version.patch).cmp(&(
        floor.major,
        floor.minor,
        floor.patch,
    )) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => cmp_pre(&version.pre, &floor.pre) != Ordering::Less,
    }
}

struct SemVer<'a> {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<PreId<'a>>,
}

enum PreId<'a> {
    Number(u64),
    Text(&'a str),
}

fn semver_parts(raw: &str) -> Option<SemVer<'_>> {
    let token = raw.strip_prefix('v').unwrap_or(raw);
    if !super::is_semver(token) {
        return None;
    }
    let without_build = token.split_once('+').map(|(core, _)| core).unwrap_or(token);
    let (core, pre) = without_build
        .split_once('-')
        .map(|(core, pre)| (core, Some(pre)))
        .unwrap_or((without_build, None));
    let mut segments = core.split('.');
    let major = segments.next()?.parse().ok()?;
    let minor = segments.next()?.parse().ok()?;
    let patch = segments.next()?.parse().ok()?;
    if segments.next().is_some() {
        return None;
    }
    let pre = match pre {
        None => Vec::new(),
        Some(text) => text.split('.').map(pre_id).collect::<Option<_>>()?,
    };
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

fn pre_id(part: &str) -> Option<PreId<'_>> {
    if part.is_empty() {
        return None;
    }
    if part.bytes().all(|byte| byte.is_ascii_digit()) {
        Some(PreId::Number(part.parse().ok()?))
    } else {
        Some(PreId::Text(part))
    }
}

fn cmp_pre(left: &[PreId<'_>], right: &[PreId<'_>]) -> Ordering {
    match (left.is_empty(), right.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            for (left, right) in left.iter().zip(right.iter()) {
                let order = match (left, right) {
                    (PreId::Number(left), PreId::Number(right)) => left.cmp(right),
                    (PreId::Text(left), PreId::Text(right)) => left.cmp(right),
                    (PreId::Number(_), PreId::Text(_)) => Ordering::Less,
                    (PreId::Text(_), PreId::Number(_)) => Ordering::Greater,
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
            left.len().cmp(&right.len())
        }
    }
}

pub(super) async fn probe_version(
    manifest: &RuntimeManifest,
    launch: &ResolvedLaunch,
    dir: &Path,
    cli_args: &[String],
) -> Result<String, &'static str> {
    if manifest.id == "pi"
        && let Some(version) = super::dependencies::adapter_version(launch_executable(launch))
    {
        return Ok(version);
    }
    let args = manifest
        .discovery
        .version_args
        .iter()
        .chain(cli_args.iter())
        .map(String::as_str)
        .collect::<Vec<_>>();
    let bytes = ManagedCli::collect(
        launch,
        &args,
        dir,
        VERSION_PROBE_BUDGET,
        1024,
        "runtime_invalid_version",
        if manifest.transport == RuntimeTransport::AcpStdio {
            CliEnvironment::Acp(None)
        } else {
            CliEnvironment::Native
        },
    )
    .await?;
    let output = std::str::from_utf8(&bytes).map_err(|_| "runtime_invalid_version")?;
    let version = version_from_output(&manifest.discovery, output)?;
    if manifest
        .discovery
        .min_version
        .as_ref()
        .is_some_and(|minimum| version_core(version) < version_core(minimum))
    {
        return Err("runtime_version_unsupported");
    }
    Ok(version.to_owned())
}

pub(super) fn launch_fingerprint(
    instance: &FrozenRuntimeInstance,
    launch: &ResolvedLaunch,
    variant: serde_json::Value,
) -> Result<String, &'static str> {
    let settings = &instance.instance.settings;
    let binary = launch
        .program
        .canonicalize()
        .map_err(|_| "runtime_not_installed")?;
    let stat = binary.metadata().map_err(|_| "runtime_not_installed")?;
    #[cfg(windows)]
    let script = &launch.script;
    #[cfg(unix)]
    let script = Option::<PathBuf>::None;
    peer_protocol::javascript_json_digest(&serde_json::json!([
        settings.manifest_id,
        settings.auth_mode,
        settings.launch_args,
        settings.idle_release_minutes,
        binary,
        stat.len(),
        stat.modified().ok(),
        script,
        launch.effective_path.to_string_lossy(),
        launch.config_override,
        launch.pi_command,
        variant,
    ]))
    .map_err(|_| "runtime_invalid_identity")
}

pub(super) fn safe_catalog_id(value: &str) -> bool {
    peer_protocol::runtime_harness::is_runtime_model_id(value) && !contains_secret(value)
}

pub(super) fn safe_effort_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && !contains_secret(value)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".:_-/".contains(&byte))
        && !value
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
}

pub(super) fn version_core(version: &str) -> Option<(u64, u64, u64)> {
    let mut segments = version.split(['-', '+']).next()?.split('.');
    Some((
        segments.next()?.parse().ok()?,
        segments.next()?.parse().ok()?,
        segments.next()?.parse().ok()?,
    ))
}

pub(super) fn version_from_output<'a>(
    discovery: &RuntimeDiscoverySpec,
    output: &'a str,
) -> Result<&'a str, &'static str> {
    let pattern = discovery
        .version_regex
        .as_deref()
        .ok_or("runtime_invalid_version")?;
    let version = regex::Regex::new(pattern)
        .map_err(|_| "runtime_invalid_version")?
        .captures(output)
        .and_then(|parts| parts.get(1))
        .map(|value| value.as_str());
    version
        .filter(|version| {
            version.len() <= 48
                && !contains_secret(version)
                && version
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".-+".contains(&byte))
        })
        .ok_or("runtime_invalid_version")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_version_probe_accepts_opencode_prefix_and_rejects_unbounded_output() {
        let discovery = &ManifestCatalog::get("opencode").unwrap().discovery;
        assert_eq!(
            version_from_output(discovery, "opencode v2.4.5\n"),
            Ok("2.4.5")
        );
        assert_eq!(
            version_from_output(discovery, "v2.4.5.7"),
            Err("runtime_invalid_version")
        );
        assert_eq!(
            version_from_output(discovery, "2.4.5+sk-synthetic-test-value"),
            Err("runtime_invalid_version")
        );
    }

    fn launch_at(program: &str) -> ResolvedLaunch {
        ResolvedLaunch {
            program: std::path::PathBuf::from(program),
            effective_path: std::ffi::OsString::new(),
            config_override: None,
            pi_command: None,
            #[cfg(windows)]
            script: None,
        }
    }

    #[test]
    fn acp_args_prefer_custom_then_named_binary_then_manifest_default() {
        let manifest = ManifestCatalog::get("antigravity_acp").unwrap();
        let mut frozen = FrozenRuntimeInstance {
            revision: 1,
            instance: crate::manifest::preset(manifest),
        };
        assert_eq!(acp_args(&frozen, &launch_at("/usr/local/bin/agy")), ["acp"]);
        assert_eq!(
            acp_args(&frozen, &launch_at("/usr/local/bin/agy.exe")),
            ["acp"]
        );
        assert_eq!(
            acp_args(&frozen, &launch_at("/usr/local/bin/agy.cmd")),
            ["acp"]
        );
        assert_eq!(
            acp_args(&frozen, &launch_at("/usr/local/bin/AGY.BAT")),
            ["acp"]
        );
        assert_eq!(
            acp_args(&frozen, &launch_at("/opt/agy_acp_server.par")),
            Vec::<&str>::new()
        );
        frozen.instance.settings.launch_args = vec!["--user-defined".into()];
        assert_eq!(
            acp_args(&frozen, &launch_at("/usr/local/bin/agy")),
            ["--user-defined"]
        );
        #[cfg(windows)]
        {
            let mut windows_launch = launch_at(r"C:\Program Files\nodejs\node.exe");
            windows_launch.script = Some(std::path::PathBuf::from(
                r"C:\Users\peer\AppData\npm\agy.cmd",
            ));
            frozen.instance.settings.launch_args.clear();
            assert_eq!(acp_args(&frozen, &windows_launch), ["acp"]);
        }
    }

    #[test]
    fn acp_policy_floor_uses_semver_precedence_not_text_order() {
        for (version, floor, admitted) in [
            ("2.4.5", "2.4.5", true),
            ("2.4.6", "2.4.5", true),
            ("2.10.0", "2.4.5", true),
            ("3.0.0", "2.4.5", true),
            ("v2.4.6", "2.4.5", true),
            ("2.4.5+build.7", "2.4.5", true),
            ("2.4.6-rc.1", "2.4.5", true),
            ("2.4.4", "2.4.5", false),
            ("2.3.9", "2.4.5", false),
            ("2.4.5-rc.1", "2.4.5", false),
            ("2.4.5-alpha", "2.4.5-alpha.1", false),
            ("2.4.5-alpha.1", "2.4.5-alpha.beta", false),
            ("2.4.5-alpha.beta", "2.4.5-beta", false),
            ("2.4.5-beta.2", "2.4.5-beta.11", false),
            ("2.4", "2.4.5", false),
            ("02.4.6", "2.4.5", false),
        ] {
            assert_eq!(
                version_at_least(version, floor),
                admitted,
                "{version} >= {floor}"
            );
        }
        let opencode = ManifestCatalog::get("opencode").unwrap().clone();
        assert!(acp_release_admitted(&opencode, "2.4.6", Some("2.4.6")).is_ok());
        assert!(acp_release_admitted(&opencode, "2.10.0", None).is_ok());
        assert!(acp_release_admitted(&opencode, "2.4.6", Some("channel.beta")).is_ok());
        assert!(acp_release_admitted(&opencode, "2.4.6", Some("not-a-release")).is_ok());
        assert_eq!(
            acp_release_admitted(&opencode, "2.4.4", Some("2.4.6")).unwrap_err(),
            "runtime_version_unsupported"
        );
        assert_eq!(
            acp_release_admitted(&opencode, "2.4.6", Some("2.4.4")).unwrap_err(),
            "runtime_version_unsupported"
        );
        assert_eq!(
            acp_release_admitted(&opencode, "2.4.6", Some("2.4.5-rc.1")).unwrap_err(),
            "runtime_version_unsupported"
        );

        let mut generic = ManifestCatalog::get("antigravity_acp").unwrap().clone();
        assert!(generic.acp_policy.is_none());
        assert!(acp_release_admitted(&generic, "1.5.2", None).is_ok());
        assert!(acp_release_admitted(&generic, "1.5.2", Some("build.19")).is_ok());
        generic.capabilities.direct_chat = false;
        assert_eq!(
            acp_release_admitted(&generic, "1.5.2", None).unwrap_err(),
            "runtime_acp_policy_unverified"
        );
        generic.capabilities.direct_chat = true;
        generic.capabilities.mid_turn_cancel = false;
        assert_eq!(
            acp_release_admitted(&generic, "1.5.2", None).unwrap_err(),
            "runtime_acp_policy_unverified"
        );
        generic.capabilities.mid_turn_cancel = true;
        generic.capabilities.approval_bridge = false;
        assert!(
            acp_release_admitted(&generic, "1.5.2", None).is_ok(),
            "direct chat does not require a worker approval bridge"
        );
        assert!(!worker_permission_ready(
            &generic,
            &ready_worker_caps(ApprovalBridge::Callback)
        ));
        generic.capabilities.approval_bridge = true;
        assert!(worker_permission_ready(
            &generic,
            &ready_worker_caps(ApprovalBridge::Callback)
        ));
        assert!(!worker_permission_ready(
            &generic,
            &ready_worker_caps(ApprovalBridge::ReadOnly)
        ));
    }

    fn ready_worker_caps(bridge: ApprovalBridge) -> RuntimeCapabilities {
        RuntimeCapabilities {
            supports_direct_chat: true,
            supports_persistent_thread: false,
            supports_mid_turn_steer: false,
            supports_approval_bridge: bridge,
            supports_mcp_passthrough: false,
            supports_browser_native: false,
            supports_resume: false,
            supports_cancel: true,
            supports_pre_dispatch_round_limit: false,
            supports_process_tree_containment: true,
            supports_image_input: Some(false),
            quota_source: peer_protocol::runtime_harness::QuotaSource::Log,
            models: vec![],
            efforts: vec![],
        }
    }
}

#[cfg(all(test, unix))]
mod unix_probe {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[path = "catalog_tests.rs"]
    mod catalog_tests;

    const NON_SEMVER_BANNER: &str = r#"#!/usr/bin/env python3
import json
import sys

if sys.argv[1:] == ["--version"]:
    print("Built on Fri Nov 20 2026 Build ID: 19f39bff-1111-2222-3333-444444444444")
    raise SystemExit(0)

for line in sys.stdin:
    if not line.strip():
        continue
    frame = json.loads(line)
    if frame.get("method") == "initialize":
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": frame["id"],
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "fixture", "version": "2.4.5"},
                "agentCapabilities": {"loadSession": True},
            },
        }), flush=True)
    elif frame.get("method") == "session/new":
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": frame["id"],
            "result": {"sessionId": "ses-fixture"},
        }), flush=True)
    elif "id" in frame:
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": frame["id"],
            "error": {"code": -32601, "message": "unsupported"},
        }), flush=True)
"#;

    #[tokio::test]
    async fn non_semver_version_banner_still_completes_acp_initialize() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("agy-fixture");
        fs::write(&binary, NON_SEMVER_BANNER).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let manifest = ManifestCatalog::get("opencode").unwrap();
        let mut instance = crate::manifest::preset(manifest);
        instance.settings.binary_path = Some(binary.to_string_lossy().into_owned());
        let frozen = FrozenRuntimeInstance {
            revision: 1,
            instance,
        };
        let result = probe_instance(&frozen).await;
        assert_eq!(result.observed.protocol.as_deref(), Some("acp_stdio"));
        assert!(result.observed.capabilities.is_some());
        assert_eq!(result.observed.version.as_deref(), Some("2.4.5"));
        assert_ne!(
            result.observed.diagnostic.as_deref(),
            Some("runtime_invalid_version")
        );
        assert_ne!(
            result.observed.diagnostic.as_deref(),
            Some("runtime_probe_timeout")
        );
        assert!(result.admitted, "{:?}", result.observed.diagnostic);
        assert_eq!(result.admission_code, None);
        let capabilities = result.observed.capabilities.unwrap();
        assert!(capabilities.supports_direct_chat);
        assert_eq!(
            capabilities.supports_approval_bridge,
            ApprovalBridge::Callback
        );
    }

    #[test]
    fn managed_marker_supplies_a_release_when_the_binary_has_no_semver() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("antigravity_acp").join("1.5.2");
        fs::create_dir_all(&root).unwrap();
        let binary = root.join("agy_acp_server.par");
        fs::write(&binary, "banner").unwrap();
        fs::write(
            root.join(".peer-installed.json"),
            r#"{"manifestId":"antigravity_acp","version":"1.5.2","binaryPath":"/managed/agy","launchArgs":[]}"#,
        )
        .unwrap();
        assert_eq!(
            installed_release_version(&binary, "antigravity_acp").as_deref(),
            Some("1.5.2")
        );
        assert_eq!(installed_release_version(&binary, "opencode"), None);
        assert_eq!(
            bounded_release("Built on Fri Nov 20 Build ID: 19f39bff"),
            None
        );
    }

    fn install_acp(
        dir: &std::path::Path,
        name: &str,
        stdout: &str,
        agent_version: Option<&str>,
    ) -> std::path::PathBuf {
        let binary = dir.join(name);
        let agent = match agent_version {
            Some(version) => format!(r#"{{"name":"fixture","version":"{version}"}}"#),
            None => r#"{"name":"fixture"}"#.to_owned(),
        };
        let source = format!(
            r#"#!/usr/bin/env python3
import json, sys
if sys.argv[1:] == ['--version']:
    print({stdout:?})
    raise SystemExit(0)
for line in sys.stdin:
    if not line.strip():
        continue
    frame = json.loads(line)
    if frame.get('method') == 'initialize':
        info = {agent}
        print(json.dumps({{'jsonrpc':'2.0','id':frame['id'],'result':{{'protocolVersion':1,'agentInfo':info,'agentCapabilities':{{'loadSession':True}}}}}}), flush=True)
    elif frame.get('method') == 'session/new':
        print(json.dumps({{'jsonrpc':'2.0','id':frame['id'],'result':{{'sessionId':'ses-fixture'}}}}), flush=True)
    elif 'id' in frame:
        print(json.dumps({{'jsonrpc':'2.0','id':frame['id'],'error':{{'code':-32601,'message':'unsupported'}}}}), flush=True)
"#,
            stdout = stdout,
            agent = agent,
        );
        fs::write(&binary, source).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        binary
    }

    fn frozen_binary(manifest_id: &str, binary: &std::path::Path) -> FrozenRuntimeInstance {
        let manifest = ManifestCatalog::get(manifest_id).unwrap();
        let mut instance = crate::manifest::preset(manifest);
        instance.settings.binary_path = Some(binary.to_string_lossy().into_owned());
        FrozenRuntimeInstance {
            revision: 1,
            instance,
        }
    }

    #[tokio::test]
    async fn cursor_json_and_protocol_errors_are_independent() {
        let dir = tempfile::tempdir().unwrap();
        let bin = install_acp(
            dir.path(),
            "cursor-agent",
            "2026.12.15-99da7c2",
            Some("1.0.0"),
        );
        let source = fs::read_to_string(&bin)
            .unwrap()
            .replace(
                "for line in sys.stdin:",
                r#"if sys.argv[1:] == ['status','--format','json']:
    print(json.dumps({'status':'authenticated','isAuthenticated':True,'token':'synthetic-secret'}))
    raise SystemExit(0)
for line in sys.stdin:"#,
            )
            .replace(
                "'result':{'sessionId':'ses-fixture'}",
                "'error':{'code':-32603,'message':'synthetic-secret'}",
            );
        for (status, auth) in [("authenticated", "authenticated"), ("partial", "unknown")] {
            fs::write(
                &bin,
                source.replace("'authenticated'", &format!("'{status}'")),
            )
            .unwrap();
            let p = probe_instance(&frozen_binary("cursor_agent", &bin)).await;
            assert_eq!(p.auth_state, auth);
            assert_eq!(p.failure_stage.as_deref(), Some("acp_session_new"));
            assert_eq!(
                p.observed.diagnostic.as_deref(),
                Some("runtime_acp_internal_error")
            );
            assert_eq!(p.status_diagnostic.is_some(), auth == "unknown");
            assert!(
                !serde_json::to_string(&p)
                    .unwrap()
                    .contains("synthetic-secret")
            );
        }
    }

    #[tokio::test]
    async fn pi_binds_a_verified_companion_for_login_and_session() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("path with spaces/node_modules");
        let pkg = root.join("pi-acp");
        let main = root.join("@earendil-works/pi-coding-agent");
        for d in [&pkg, &main, &root.join(".bin")] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(
            pkg.join("package.json"),
            r#"{"name":"pi-acp","version":"0.0.35"}"#,
        )
        .unwrap();
        let bin = install_acp(&pkg, "pi-acp", "0.0.35", Some("0.0.35"));
        let cli = main.join("pi");
        fs::write(&cli, "#!/bin/sh\necho 1.11.0\n").unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(&cli, root.join(".bin/pi")).unwrap();
        let source = fs::read_to_string(&bin).unwrap().replace(
            "import json, sys",
            &format!(
                "import json, sys, os\\nassert os.environ['PI_ACP_PI_COMMAND']=={:?}",
                cli.canonicalize().unwrap()
            )
            .replace("\\n", "\n"),
        );
        fs::write(&bin, source).unwrap();
        let f = frozen_binary("pi", &bin);
        let p = probe_instance(&f).await;
        assert_eq!(p.companion_version.as_deref(), Some("1.11.0"));
        assert_eq!(p.protocol_state, "passed", "{p:?}");
        assert_eq!(
            login_plan(&f).await.unwrap()["program"],
            serde_json::json!(cli.canonicalize().unwrap())
        );
        fs::write(&cli, "#!/bin/sh\necho 0.80.0\n").unwrap();
        assert_eq!(
            login_plan(&f).await.unwrap_err(),
            "runtime_companion_too_old"
        );
    }

    async fn acquire_binary(
        manifest_id: &str,
        binary: &std::path::Path,
    ) -> Result<(), &'static str> {
        let frozen = frozen_binary(manifest_id, binary);
        let root = binary.parent().unwrap().canonicalize().unwrap();
        let binding = RuntimeBinding {
            kind: RuntimeKind::Acp,
            acp_product_id: Some(manifest_id.to_owned()),
            ..RuntimeBinding::default()
        };
        crate::harness::AcpLease::acquire(&root, &root, &frozen, &binding)
            .await?
            .finish(false)
            .await
    }

    #[tokio::test]
    async fn policy_floor_admits_newer_opencode_and_rejects_older_releases() {
        for (stdout, agent, admitted, code) in [
            ("opencode v2.4.6", Some("2.4.6"), true, None),
            ("opencode v2.10.0", Some("2.10.0"), true, None),
            ("opencode v3.0.0", Some("3.0.0"), true, None),
            (
                "opencode v2.4.4",
                Some("2.4.4"),
                false,
                Some("runtime_version_unsupported"),
            ),
            (
                "opencode v2.3.9",
                Some("2.3.9"),
                false,
                Some("runtime_version_unsupported"),
            ),
            (
                "opencode v2.4.6",
                Some("2.4.4"),
                false,
                Some("runtime_version_unsupported"),
            ),
            ("opencode v2.4.6", Some("channel.beta"), true, None),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let binary = install_acp(dir.path(), "opencode", stdout, agent);
            let result = probe_instance(&frozen_binary("opencode", &binary)).await;
            assert_eq!(
                result.admitted, admitted,
                "{stdout} agent={agent:?} {:?}",
                result.observed.diagnostic
            );
            assert_eq!(result.admission_code.as_deref(), code);
            if admitted {
                let capabilities = result.observed.capabilities.as_ref().unwrap();
                assert!(capabilities.supports_direct_chat);
                assert_eq!(
                    capabilities.supports_approval_bridge,
                    ApprovalBridge::Callback
                );
            }
        }
    }

    #[tokio::test]
    async fn generic_acp_without_policy_is_admitted_after_initialize() {
        let dir = tempfile::tempdir().unwrap();
        let binary = install_acp(dir.path(), "agy", "antigravity 1.5.2", Some("1.5.2"));
        let result = probe_instance(&frozen_binary("antigravity_acp", &binary)).await;
        assert!(result.admitted, "{:?}", result.observed.diagnostic);
        assert_eq!(result.observed.version.as_deref(), Some("1.5.2"));
        assert_eq!(result.observed.protocol.as_deref(), Some("acp_stdio"));
        let capabilities = result.observed.capabilities.unwrap();
        assert!(capabilities.supports_direct_chat);
        assert_eq!(
            capabilities.supports_approval_bridge,
            ApprovalBridge::Callback
        );
        assert!(capabilities.supports_cancel);
        assert!(capabilities.models.is_empty());
        acquire_binary("antigravity_acp", &binary).await.unwrap();
    }

    #[tokio::test]
    async fn session_new_authentication_required_is_needs_login() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("agy_acp_server.par");
        fs::write(
            &binary,
            r#"#!/usr/bin/env python3
import json, sys
if sys.argv[1:] == ["--version"]:
    print("antigravity 1.5.2")
    raise SystemExit(0)
for line in sys.stdin:
    if not line.strip():
        continue
    frame = json.loads(line)
    if frame.get("method") == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"result":{"protocolVersion":2,"info":{"name":"antigravity-acp","version":"1.5.2"},"agentCapabilities":{"loadSession":True}}}), flush=True)
    elif frame.get("method") == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"error":{"code":-32000,"message":"Authentication required"}}), flush=True)
    elif "id" in frame:
        print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"error":{"code":-32601,"message":"unsupported"}}), flush=True)
"#,
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let result = probe_instance(&frozen_binary("antigravity_acp", &binary)).await;
        assert!(!result.admitted, "{:?}", result.observed.diagnostic);
        assert_eq!(
            result.observed.diagnostic.as_deref(),
            Some("runtime_acp_auth_required")
        );
        assert_eq!(
            result.admission_code.as_deref(),
            Some("runtime_acp_auth_required")
        );
        assert_eq!(result.observed.protocol.as_deref(), Some("acp_stdio"));
        let models = result
            .observed
            .capabilities
            .as_ref()
            .map(|caps| caps.models.len())
            .unwrap_or(0);
        assert_eq!(models, 0);
    }

    #[tokio::test]
    async fn lease_acquire_falls_back_when_version_probe_is_not_semver() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("antigravity_acp").join("1.5.2");
        fs::create_dir_all(&root).unwrap();
        let binary = install_acp(
            &root,
            "agy",
            "Built on Fri Nov 20 2026 Build ID: 19f39bff-1111-2222-3333-444444444444",
            None,
        );
        fs::write(
            root.join(".peer-installed.json"),
            r#"{"manifestId":"antigravity_acp","version":"1.5.2","binaryPath":"/managed/agy","launchArgs":[]}"#,
        )
        .unwrap();
        let observed = probe_instance(&frozen_binary("antigravity_acp", &binary)).await;
        assert_eq!(observed.observed.version.as_deref(), Some("1.5.2"));
        assert!(observed.admitted, "{:?}", observed.observed.diagnostic);
        acquire_binary("antigravity_acp", &binary).await.unwrap();
    }

    #[tokio::test]
    async fn lease_acquire_falls_back_when_version_probe_times_out() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("opencode");
        fs::write(
            &binary,
            r#"#!/usr/bin/env python3
import json, sys, time
if sys.argv[1:] == ["--version"]:
    time.sleep(30)
    print("opencode v2.4.6")
    raise SystemExit(0)
for line in sys.stdin:
    if not line.strip():
        continue
    frame = json.loads(line)
    if frame.get("method") == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"result":{"protocolVersion":1,"agentInfo":{"name":"fixture","version":"2.4.6"},"agentCapabilities":{"loadSession":True}}}), flush=True)
    elif frame.get("method") == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"result":{"sessionId":"ses-fixture"}}), flush=True)
    elif "id" in frame:
        print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"error":{"code":-32601,"message":"unsupported"}}), flush=True)
"#,
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let result = probe_instance(&frozen_binary("opencode", &binary)).await;
        assert_eq!(result.observed.version.as_deref(), Some("2.4.6"));
        assert!(result.admitted, "{:?}", result.observed.diagnostic);
        assert_ne!(
            result.observed.diagnostic.as_deref(),
            Some("runtime_probe_timeout")
        );
        acquire_binary("opencode", &binary).await.unwrap();
    }

    fn live_file(env_key: &str, relative: &str) -> Option<std::path::PathBuf> {
        if let Some(value) = std::env::var_os(env_key) {
            let path = std::path::PathBuf::from(value);
            return path.is_file().then_some(path);
        }
        let home = std::env::var_os("HOME")?;
        let path = std::path::PathBuf::from(home).join(relative);
        path.is_file().then_some(path)
    }

    fn find_named(dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
        let entries = fs::read_dir(dir).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.file_name().and_then(|item| item.to_str()) == Some(name) && path.is_file() {
                return Some(path);
            }
            if path.is_dir()
                && let Some(found) = find_named(&path, name)
            {
                return Some(found);
            }
        }
        None
    }

    /// Read-only check of the signed-in local engines. It does not open the instance store.
    #[tokio::test]
    #[ignore = "touches the caller HOME account; set PEER_ACP_LIVE=1"]
    async fn live_acp_catalog_probe() {
        if std::env::var("PEER_ACP_LIVE").ok().as_deref() != Some("1") {
            return;
        }
        let agy = live_file("PEER_ACP_LIVE_AGY", ".local/bin/agy").expect("logged-in agy");
        let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("HOME"));
        let par = std::env::var_os("PEER_ACP_LIVE_PAR")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_file())
            .or_else(|| {
                find_named(
                    &home.join(".peer-agent/runtimes/managed/antigravity_acp"),
                    "agy_acp_server.par",
                )
            })
            .expect("managed agy_acp_server.par");
        let agy_probe = probe_instance(&frozen_binary("antigravity_acp", &agy)).await;
        let agy_models = agy_probe
            .observed
            .capabilities
            .as_ref()
            .map(|caps| caps.models.clone())
            .unwrap_or_default();
        let agy_efforts = agy_probe
            .observed
            .capabilities
            .as_ref()
            .map(|caps| caps.efforts.clone())
            .unwrap_or_default();
        eprintln!(
            "live agy admitted={} models={} efforts={:?} diagnostic={:?}",
            agy_probe.admitted,
            agy_models.len(),
            agy_efforts,
            agy_probe.observed.diagnostic
        );
        assert!(agy_probe.admitted, "{:?}", agy_probe.observed.diagnostic);
        assert!(agy_models.len() >= 8, "{agy_models:?}");
        assert!(
            agy_efforts.iter().any(|level| level == "high"),
            "{agy_efforts:?}"
        );

        let par_probe = probe_instance(&frozen_binary("antigravity_acp", &par)).await;
        eprintln!(
            "live par admitted={} diagnostic={:?} version={:?}",
            par_probe.admitted, par_probe.observed.diagnostic, par_probe.observed.version
        );
        assert!(!par_probe.admitted);
        assert_eq!(
            par_probe.observed.diagnostic.as_deref(),
            Some("runtime_acp_auth_required")
        );

        if let Some(cursor) = live_file("PEER_ACP_LIVE_CURSOR", ".local/bin/cursor-agent") {
            let cursor_probe = probe_instance(&frozen_binary("cursor_agent", &cursor)).await;
            let cursor_models = cursor_probe
                .observed
                .capabilities
                .as_ref()
                .map(|caps| caps.models.clone())
                .unwrap_or_default();
            eprintln!(
                "live cursor admitted={} models={} elapsed={:?} diagnostic={:?} sample={:?}",
                cursor_probe.admitted,
                cursor_models.len(),
                cursor_probe.elapsed_ms,
                cursor_probe.observed.diagnostic,
                cursor_models
                    .iter()
                    .find(|id| id.contains('['))
                    .or(cursor_models.first())
            );
            assert!(
                cursor_probe.admitted,
                "{:?}",
                cursor_probe.observed.diagnostic
            );
            assert!(
                cursor_models
                    .iter()
                    .any(|id| id.contains('[') && id.contains('=') && id.contains(','))
            );
            assert!(cursor_probe.elapsed_ms.unwrap_or(u64::MAX) < 20_000);
        }
    }
}

#[test]
fn session_auth_failure_is_scoped_to_frozen_account_and_explicit_recheck() {
    let mut frozen = FrozenRuntimeInstance {
        revision: 1,
        instance: crate::manifest::preset(ManifestCatalog::get("cursor_agent").unwrap()),
    };
    frozen.instance.settings.instance_id = "cursor:isolated-recheck".into();
    let key = auth_key(&frozen);
    reject_account(key.as_deref(), &"runtime_acp_request_failed");
    assert!(!rejected(&frozen));
    reject_account(key.as_deref(), &"runtime_acp_auth_required");
    assert!(rejected(&frozen));
    frozen.instance.settings.config_dir = Some("/other".into());
    assert!(!rejected(&frozen));
    frozen.instance.settings.config_dir = None;
    recheck_account(&frozen);
    assert!(!rejected(&frozen));
}

#[test]
fn cursor_status_only_accepts_explicit_success() {
    for (text, ok) in [
        (
            "✓ Logged in as account-127\nTeam: Work\nSession key: hidden",
            true,
        ),
        ("✔ Logged in as user", true),
        ("Logged in as a@b\nError", false),
        ("Not logged in\nLogged in as user", false),
    ] {
        assert_eq!(
            acp_status("cursor_agent", true, text.as_bytes()) == "authenticated",
            ok
        );
        assert_eq!(
            acp_status("cursor_agent", false, text.as_bytes()),
            "unknown"
        );
    }
    assert_eq!(
        cursor_json(br#"{"status":"authenticated","isAuthenticated":false}"#),
        None
    );
    assert_eq!(
        cursor_json(br#"{"isAuthenticated":false}"#),
        Some("auth_required")
    );
    assert_eq!(
        cursor_json(br#"{"status":"partial","isAuthenticated":true}"#),
        None
    );
}
