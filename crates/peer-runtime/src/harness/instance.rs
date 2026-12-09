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
        ApprovalBridge, RuntimeAdmissionDiagnostic, RuntimeBinding, RuntimeKind, RuntimeProbeResult,
    },
    runtime_manifest::*,
};
use std::path::{Path, PathBuf};

pub fn validate_binary_override(path: &Path) -> Result<(), InstanceStoreError> {
    cli_resolve::validate_override(path)
        .map(|_| ())
        .map_err(|_| InstanceStoreError::new("RUNTIME_INSTANCE_INVALID_BINARY"))
}

pub fn discovered_instances(snapshot: &RuntimeInstanceStoreSnapshot) -> Vec<RuntimeInstanceConfig> {
    ManifestCatalog::list()
        .filter(|manifest| !manifest.discovery.binary_names.is_empty())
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
        match self.manifest().transport {
            RuntimeTransport::PeerNative => RuntimeKind::Peer,
            RuntimeTransport::CodexAppServer => RuntimeKind::Codex,
            RuntimeTransport::ClaudeStreamJson => RuntimeKind::ClaudeCode,
            RuntimeTransport::AcpStdio => RuntimeKind::Acp,
        }
    }
}

pub(super) async fn resolve_instance(
    instance: &FrozenRuntimeInstance,
    probe_home: Option<&Path>,
) -> Result<ResolvedLaunch, &'static str> {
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
    if let Some(name) = &auth.config_dir_env {
        let config = if let Some(home) = probe_home
            .filter(|_| instance.kind() == RuntimeKind::Acp || settings.config_dir.is_none())
        {
            let path = home.join("engine-config");
            std::fs::create_dir(&path).map_err(|_| "runtime_probe_directory")?;
            Some(path)
        } else if let Some(path) = settings.config_dir.as_deref() {
            let path = Path::new(path);
            if !path.is_dir() {
                return Err("runtime_config_dir_unavailable");
            }
            Some(
                path.canonicalize()
                    .map_err(|_| "runtime_config_dir_unavailable")?,
            )
        } else {
            None
        };
        launch.config_override = config.map(|path| (name.clone(), path));
    }
    Ok(launch)
}

/// A Codex launch observed and admitted through the same frozen instance.
pub struct AdmittedCodexLaunch(pub(super) ResolvedLaunch);

pub async fn admit_codex_instance(
    instance: &FrozenRuntimeInstance,
    binding: &RuntimeBinding,
) -> Result<AdmittedCodexLaunch, RuntimeDenied> {
    let (probe, admission, launch) = observe_instance(instance, Some(binding)).await;
    admission?;
    launch.map(AdmittedCodexLaunch).ok_or(RuntimeDenied {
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
    let (_, admission, launch) = observe_instance(instance, Some(binding)).await;
    admission?;
    launch
        .map(claude::AdmittedClaudeLaunch)
        .ok_or_else(mismatch)
}

pub async fn admit_acp_instance(
    instance: &FrozenRuntimeInstance,
    binding: &RuntimeBinding,
) -> Result<(), RuntimeDenied> {
    let (_, admission, _) = observe_instance(instance, Some(binding)).await;
    admission
}

pub async fn admit_direct_instance(
    instance: &FrozenRuntimeInstance,
    binding: &RuntimeBinding,
) -> Result<(), RuntimeDenied> {
    let (_, admission, _) = observe_instance(instance, Some(binding)).await;
    admission
}

pub async fn probe_instance(instance: &FrozenRuntimeInstance) -> RuntimeInstanceProbeResult {
    observe_instance(instance, None).await.0
}

pub async fn admit_worker_instance(
    instance: &FrozenRuntimeInstance,
    binding: &RuntimeBinding,
    permissions: super::RuntimePermissionTranslator,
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
    if instance.kind() == RuntimeKind::Codex
        && permissions != super::RuntimePermissionTranslator::ReadOnly
    {
        return Err(denied("runtime_worker_permission_unverified", "scoped_worker_writes".into(),
            "The observed Codex protocol does not prove that all Worker writes cross the approval bridge.".into()));
    }
    if !instance.manifest().capabilities.approval_bridge {
        return Err(denied(
            "runtime_worker_permission_unverified",
            "approval_bridge".into(),
            "Worker effects require a verified host approval callback.".into(),
        ));
    }
    let (probe, direct, _) = observe_instance(instance, Some(binding)).await;
    direct.map_err(|mut denial| {
        denial.role = HarnessRole::Worker;
        denial
    })?;
    if !probe.observed.capabilities.is_some_and(|caps| {
        caps.supports_approval_bridge == ApprovalBridge::Callback
            && caps.supports_process_tree_containment
            && caps.supports_cancel
    }) {
        return Err(denied(
            "runtime_worker_permission_unverified",
            "approval_bridge".into(),
            "The installed driver failed the Worker permission and stop probe.".into(),
        ));
    }
    Ok(())
}

async fn observe_instance(
    instance: &FrozenRuntimeInstance,
    binding: Option<&RuntimeBinding>,
) -> (
    RuntimeInstanceProbeResult,
    Result<(), RuntimeDenied>,
    Option<ResolvedLaunch>,
) {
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
    let mut installation_path = None;
    let mut routing_models = vec![];
    let outcome = async {
        if !instance.instance.settings.enabled {
            return Err("runtime_instance_disabled");
        }
        if kind == RuntimeKind::Peer {
            return Ok(None);
        }
        let dir = tempfile::tempdir().map_err(|_| "runtime_probe_directory")?;
        let mut launch = resolve_instance(instance, Some(dir.path())).await?;
        let claude_config = if kind == RuntimeKind::ClaudeCode {
            let config = launch.config_override.take();
            // The installed binary is checked with an empty account rather
            // than loading the instance's live credentials or settings.
            config
        } else {
            None
        };
        #[cfg(windows)]
        let executable_path = launch.script.as_ref().unwrap_or(&launch.program);
        #[cfg(unix)]
        let executable_path = &launch.program;
        installation_path = executable_path
            .to_str()
            .filter(|path| !contains_secret(path))
            .map(str::to_owned);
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
        let soft_version_failure = probed.as_ref().err().copied().filter(|code| {
            kind == RuntimeKind::Acp
                && matches!(*code, "runtime_invalid_version" | "runtime_probe_timeout")
        });
        if let Err(code) = &probed
            && soft_version_failure.is_none()
        {
            return Err(*code);
        }
        if let Ok(version) = &probed {
            observed.version = Some(version.clone());
        }
        if kind == RuntimeKind::Acp {
            let args = acp_args(instance, &launch);
            let mut client =
                GenericAcpClientDriver::connect(manifest, &launch, &args, dir.path(), true).await?;
            let version = match probed {
                Ok(version) => version,
                Err(_) => match client
                    .agent_version()
                    .or_else(|| installed_release_version(executable_path, &manifest.id))
                    .or_else(|| managed_manifest_version(manifest))
                {
                    Some(version) => version,
                    None => {
                        let error = soft_version_failure.unwrap_or("runtime_invalid_version");
                        let _ = client.stop().await;
                        return Err(error);
                    }
                },
            };
            observed.version = Some(version.clone());
            let verified = acp_policy_matches(manifest, &client, &version);
            observed.protocol = Some("acp_stdio".into());
            let mut capabilities = client.capabilities(manifest, verified);
            if verified && manifest.capabilities.model_catalog {
                let preferred = binding.and_then(|row| row.model.as_deref());
                let catalog = client.probe_catalog(preferred).await;
                capabilities.models = catalog
                    .models
                    .into_iter()
                    .filter(|model| safe_catalog_id(model))
                    .collect();
                capabilities.efforts = catalog
                    .efforts
                    .into_iter()
                    .filter(|effort| safe_catalog_id(effort))
                    .collect();
                let default_effort = catalog.default_effort.filter(|effort| {
                    safe_catalog_id(effort)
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
                            .retain(|effort| safe_catalog_id(effort));
                        model.default_reasoning_effort.clone_from(&default_effort);
                        model
                    })
                    .collect();
            }
            observed.capabilities = Some(capabilities);
            client.stop().await?;
            if !verified {
                return Err("runtime_acp_policy_unverified");
            }
            return Ok(None);
        }
        let version = probed?;
        match kind {
            RuntimeKind::ClaudeCode => {
                claude::verify_version(&version)?;
                routing_models = claude::handshake(&launch, dir.path()).await?;
                observed.protocol = Some("claude_stream_json".into());
                let mut capabilities = claude::capabilities();
                capabilities.models = routing_models.iter().map(|row| row.id.clone()).collect();
                observed.capabilities = Some(capabilities);
                launch.config_override = claude_config;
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
                            .retain(|effort| safe_catalog_id(effort));
                        model.default_reasoning_effort = model
                            .default_reasoning_effort
                            .filter(|effort| safe_catalog_id(effort));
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
                    .filter(|effort| safe_catalog_id(effort))
                    .collect();
                observed.protocol = Some("codex_app_server".into());
                observed.capabilities = Some(capabilities);
            }
            _ => return Err("runtime_execution_driver_pending"),
        }
        // The temporary probe home never travels into production. Explicit
        // account directories are retained for both the probe and the turn.
        if instance.instance.settings.config_dir.is_none() {
            launch.config_override = None;
        }
        Ok(Some(launch))
    }
    .await;
    observed.diagnostic = outcome.as_ref().err().map(|code| (*code).to_owned());
    let default_binding = RuntimeBinding {
        kind,
        acp_product_id: (kind == RuntimeKind::Acp).then(|| manifest.id.clone()),
        instance_id: (kind == RuntimeKind::Acp)
            .then(|| instance.instance.settings.instance_id.clone()),
        ..RuntimeBinding::default()
    };
    let admission = match &outcome {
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
    let result = RuntimeInstanceProbeResult {
        observed,
        manifest_id: manifest.id.clone(),
        transport: manifest.transport,
        installation_path,
        elapsed_ms: Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
        admitted: admission.is_ok(),
        admission_code: admission.as_ref().err().map(|denial| denial.code.into()),
        routing_models,
    };
    (result, admission, outcome.ok().flatten())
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

pub(super) fn acp_policy_matches(
    manifest: &RuntimeManifest,
    driver: &GenericAcpClientDriver,
    version: &str,
) -> bool {
    manifest
        .acp_policy
        .as_ref()
        .is_some_and(|policy| policy.verified_version == version)
        && driver.agent_matches_version(version)
}

pub(super) async fn probe_version(
    manifest: &RuntimeManifest,
    launch: &ResolvedLaunch,
    dir: &Path,
    cli_args: &[String],
) -> Result<String, &'static str> {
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
        variant,
    ]))
    .map_err(|_| "runtime_invalid_identity")
}

pub(super) fn safe_catalog_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !contains_secret(value)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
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
}

#[cfg(all(test, unix))]
mod unix_probe {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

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
}
