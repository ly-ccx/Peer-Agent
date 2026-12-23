//! Host-specific managed install plans projected from the official ACP registry.
//! Download URLs stay inside Core. The desktop only receives [`ManagedInstallSummary`].
use peer_protocol::runtime_manifest::{ManagedInstallKind, ManagedInstallSummary, RuntimeManifest};
use serde::Deserialize;
use std::collections::BTreeMap;

const NATIVE_NPM: &[NativeNpm] = &[
    NativeNpm {
        manifest_id: "codex",
        package: "@openai/codex",
        bin: "codex",
        manual: "npm install -g @openai/codex",
    },
    NativeNpm {
        manifest_id: "claude_code",
        package: "@anthropic-ai/claude-code",
        bin: "claude",
        manual: "npm install -g @anthropic-ai/claude-code@latest",
    },
    NativeNpm {
        manifest_id: "gemini_cli",
        package: "@google/gemini-cli",
        bin: "gemini",
        manual: "npm install -g @google/gemini-cli",
    },
    NativeNpm {
        manifest_id: "qwen_code",
        package: "@qwen-code/qwen-code",
        bin: "qwen",
        manual: "npm install -g @qwen-code/qwen-code",
    },
];

#[derive(Clone, Copy)]
struct NativeNpm {
    manifest_id: &'static str,
    package: &'static str,
    bin: &'static str,
    manual: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RuntimeInstallPlan {
    pub manifest_id: String,
    pub version: String,
    pub kind: PlanKind,
    pub website: Option<String>,
    pub manual_command: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PlanKind {
    Binary {
        archive_url: String,
        cmd: String,
        args: Vec<String>,
        sha256: Option<String>,
    },
    Npm {
        package: String,
        bin: Option<String>,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Uvx {
        package: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
}

impl RuntimeInstallPlan {
    pub(crate) fn kind_name(&self) -> ManagedInstallKind {
        match self.kind {
            PlanKind::Binary { .. } => ManagedInstallKind::Binary,
            PlanKind::Npm { .. } => ManagedInstallKind::Npm,
            PlanKind::Uvx { .. } => ManagedInstallKind::Uvx,
        }
    }

    pub(crate) fn launch_args(&self) -> &[String] {
        match &self.kind {
            PlanKind::Binary { args, .. }
            | PlanKind::Npm { args, .. }
            | PlanKind::Uvx { args, .. } => args,
        }
    }

    pub(crate) fn env(&self) -> BTreeMap<String, String> {
        match &self.kind {
            PlanKind::Npm { env, .. } | PlanKind::Uvx { env, .. } => env.clone(),
            PlanKind::Binary { .. } => BTreeMap::new(),
        }
    }

    fn summary(&self, manifest: &RuntimeManifest) -> ManagedInstallSummary {
        let label = match &self.kind {
            PlanKind::Npm { package, .. } if self.manifest_id == "pi" => {
                Some(format!("{package} + {PI_CLI}"))
            }
            PlanKind::Npm { package, .. } | PlanKind::Uvx { package, .. } => Some(package.clone()),
            PlanKind::Binary { .. } => None,
        };
        ManagedInstallSummary {
            supported: true,
            kind: self.kind_name(),
            version: Some(self.version.clone()),
            label,
            website: self.website.clone(),
            login_hint: manifest.discovery.login_hint.clone(),
            manual_command: self.manual_command.clone(),
        }
    }
}

pub fn host_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-aarch64",
        ("macos", "x86_64") => "darwin-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("linux", "x86_64") => "linux-x86_64",
        ("windows", "x86_64") => "windows-x86_64",
        ("windows", "aarch64") => "windows-aarch64",
        _ => "unsupported",
    }
}

pub fn attach_managed_install(manifest: &mut RuntimeManifest) {
    manifest.managed_install = summary_for(manifest, host_target());
}

pub(crate) fn plan_for_host(manifest_id: &str) -> Option<RuntimeInstallPlan> {
    plan_for(manifest_id, host_target())
}

pub(crate) fn summary_for(
    manifest: &RuntimeManifest,
    platform: &str,
) -> Option<ManagedInstallSummary> {
    Some(plan_for(&manifest.id, platform)?.summary(manifest))
}

pub(crate) const PI_CLI: &str = "@earendil-works/pi-coding-agent@1.11.0";

// Upstream release API asset digests. These are raw executables, not shell installers.
fn omp(platform: &str) -> Option<RuntimeInstallPlan> {
    let target = match platform {
        "linux-aarch64" if cfg!(target_env = "musl") => "linux-musl-aarch64",
        "linux-x86_64" if cfg!(target_env = "musl") => "linux-musl-x86_64",
        other => other,
    };
    let (asset, hash) = match target {
        "darwin-aarch64" => (
            "omp-darwin-arm64",
            "7b297508471e12078e72c4abd7acf020f106075f8f2d3b28504a3d95a6211678",
        ),
        "darwin-x86_64" => (
            "omp-darwin-x64",
            "1fb6a65f6988077e77ad6d1d5a7f8c305cfca765182427ab4423ae82d5f6cf32",
        ),
        "linux-aarch64" => (
            "omp-linux-arm64",
            "40f99ec25878ccbec94a0239f936a0150e2c608f3f57f81775a6554304769748",
        ),
        "linux-musl-aarch64" => (
            "omp-linux-musl-arm64",
            "5f932e1f86bcdc42945a37419fe5ad691d510bce813e909c6ff252a9145f63bc",
        ),
        "linux-musl-x86_64" => (
            "omp-linux-musl-x64",
            "fdec2830049043309c3d3a9ae7942f7e5bb404945834390c7bfc0ff5b4463703",
        ),
        "linux-x86_64" => (
            "omp-linux-x64",
            "9e7bc1217986edbf40c013fa89b41bced3b8befd427bace736d0aa74415108e9",
        ),
        "windows-aarch64" => (
            "omp-windows-arm64.exe",
            "ed57e40cd1192988d8a6b295d3929b23d5e6ad14485dd1a7a68329853f473db9",
        ),
        "windows-x86_64" => (
            "omp-windows-x64.exe",
            "e08192da61edf1681d4b552c3300dddd4b4681db5bf659376de1f8d5ab7b58a9",
        ),
        _ => return None,
    };
    Some(RuntimeInstallPlan {
        manifest_id: "omp".into(),
        version: "19.8.9".into(),
        kind: PlanKind::Binary {
            archive_url: format!(
                "https://github.com/can1357/oh-my-pi/releases/download/v19.8.9/{asset}"
            ),
            cmd: if asset.ends_with(".exe") {
                "./omp.exe"
            } else {
                "./omp"
            }
            .into(),
            args: vec![],
            sha256: Some(hash.into()),
        },
        website: Some("https://github.com/can1357/oh-my-pi/releases/tag/v19.8.9".into()),
        manual_command: Some("brew install can1357/tap/omp".into()),
    })
}

#[test]
fn omp_release_is_pinned_on_all_hosts() {
    for host in [
        "darwin-aarch64",
        "darwin-x86_64",
        "linux-aarch64",
        "linux-x86_64",
        "windows-aarch64",
        "windows-x86_64",
    ] {
        let plan = plan_for("omp", host).unwrap();
        assert!(
            matches!(plan.kind,PlanKind::Binary{archive_url,sha256:Some(digest),..} if archive_url.contains("/v19.8.9/omp-") && digest.len()==64 && digest.bytes().all(|b|b.is_ascii_hexdigit()))
        );
    }
    assert!(plan_for("omp", "unsupported").is_none());
}

pub(crate) fn plan_for(manifest_id: &str, platform: &str) -> Option<RuntimeInstallPlan> {
    if manifest_id == "omp" {
        return omp(platform);
    }
    if matches!(manifest_id, "peer" | "custom_acp") {
        return None;
    }
    if let Some(native) = NATIVE_NPM
        .iter()
        .find(|item| item.manifest_id == manifest_id)
    {
        return Some(RuntimeInstallPlan {
            manifest_id: manifest_id.to_owned(),
            version: package_version(native.package)
                .unwrap_or("latest")
                .to_owned(),
            kind: PlanKind::Npm {
                package: native.package.to_owned(),
                bin: Some(native.bin.to_owned()),
                args: Vec::new(),
                env: BTreeMap::new(),
            },
            website: registry_agent(&registry_id(manifest_id).unwrap_or_default()).and_then(
                |agent| https_url(agent.website.as_deref().or(agent.repository.as_deref())),
            ),
            manual_command: Some(native.manual.to_owned()),
        });
    }
    let agent = registry_agent(&registry_id(manifest_id)?)?;
    let website = https_url(agent.website.as_deref().or(agent.repository.as_deref()));
    let version = bounded(
        agent
            .version
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("unversioned"),
    );
    if let Some(binary) = agent.distribution.binary.get(platform) {
        let archive = binary.archive.trim();
        if archive.starts_with("https://") && !binary.cmd.trim().is_empty() {
            let manual = clean_manual_command(&binary.cmd, &binary.args);
            return Some(RuntimeInstallPlan {
                manifest_id: manifest_id.to_owned(),
                version,
                kind: PlanKind::Binary {
                    archive_url: archive.to_owned(),
                    cmd: binary.cmd.clone(),
                    args: binary.args.clone(),
                    sha256: normalize_sha256(binary.sha256.as_deref()),
                },
                website,
                manual_command: manual,
            });
        }
    }
    if let Some(package) = package_plan(&agent.distribution.npx) {
        let (spec, args, env) = package;
        let manual = runner_command("npx", &spec, &args);
        return Some(RuntimeInstallPlan {
            manifest_id: manifest_id.to_owned(),
            version: agent
                .version
                .clone()
                .or_else(|| package_version(&spec).map(str::to_owned))
                .map(|value| bounded(&value))
                .unwrap_or_else(|| "latest".into()),
            kind: PlanKind::Npm {
                bin: package_bin_guess(&spec),
                package: spec.clone(),
                args,
                env,
            },
            website,
            manual_command: Some(if manifest_id == "pi" {
                format!("npm install -g {spec} {PI_CLI}")
            } else {
                manual
            }),
        });
    }
    if let Some((spec, args, env)) = package_plan(&agent.distribution.uvx) {
        let manual = runner_command("uvx", &spec, &args);
        return Some(RuntimeInstallPlan {
            manifest_id: manifest_id.to_owned(),
            version: agent
                .version
                .clone()
                .or_else(|| package_version(&spec).map(str::to_owned))
                .map(|value| bounded(&value))
                .unwrap_or_else(|| "latest".into()),
            kind: PlanKind::Uvx {
                package: spec,
                args,
                env,
            },
            website,
            manual_command: Some(manual),
        });
    }
    None
}

fn registry_id(manifest_id: &str) -> Option<String> {
    Some(
        match manifest_id {
            "opencode" => "opencode",
            "cursor_agent" => "cursor",
            "kiro" => "kiro",
            "kimi_cli" => "kimi",
            "pi" => "pi-acp",
            "codex" => "codex-acp",
            "claude_code" => "claude-acp",
            "gemini_cli" => "gemini",
            "qwen_code" => "qwen-code",
            other => return Some(other.replace('_', "-")),
        }
        .to_owned(),
    )
}

fn package_plan(
    package: &Option<PackageSpec>,
) -> Option<(String, Vec<String>, BTreeMap<String, String>)> {
    let package = package.as_ref()?;
    let spec = package.package.trim();
    if spec.is_empty() || spec.len() > 200 {
        return None;
    }
    let args = package
        .args
        .iter()
        .filter(|arg| !arg.is_empty() && arg.len() <= 120)
        .cloned()
        .collect();
    let env = package
        .env
        .iter()
        .filter(|(key, value)| env_key_ok(key) && !value.is_empty() && value.len() <= 4096)
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    Some((spec.to_owned(), args, env))
}

fn env_key_ok(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some(char) if char.is_ascii_uppercase())
        && (3..=64).contains(&key.len())
        && key
            .chars()
            .all(|char| char.is_ascii_uppercase() || char.is_ascii_digit() || char == '_')
        && !matches!(
            key,
            "PATH" | "PATHEXT" | "HOME" | "USERPROFILE" | "NODE_OPTIONS" | "SHELL" | "COMSPEC"
        )
        && !key.starts_with("LD_")
        && !key.starts_with("DYLD_")
}

fn package_version(spec: &str) -> Option<&str> {
    if let Some((_, version)) = spec.split_once("==") {
        return (!version.is_empty()).then_some(version);
    }
    let rest = spec.strip_prefix('@').unwrap_or(spec);
    rest.split_once('@')
        .map(|(_, version)| version)
        .filter(|version| !version.is_empty())
}

fn package_bin_guess(spec: &str) -> Option<String> {
    let name = spec.split_once("==").map(|(name, _)| name).unwrap_or(spec);
    let name = if let Some(scoped) = name.strip_prefix('@') {
        scoped
            .split_once('@')
            .map(|(name, _)| name)
            .unwrap_or(scoped)
    } else {
        name.split_once('@').map(|(name, _)| name).unwrap_or(name)
    };
    let base = name.rsplit('/').next().unwrap_or(name);
    (!base.is_empty()).then(|| base.to_owned())
}

fn runner_command(tool: &str, package: &str, args: &[String]) -> String {
    let mut parts = if tool == "npx" {
        vec!["npx".into(), "-y".into(), package.to_owned()]
    } else {
        vec!["uvx".into(), package.to_owned()]
    };
    parts.extend(args.iter().cloned());
    bounded(&parts.join(" "))
}

/// A bare archive entry such as `agy_acp_server.par` is not an install command.
fn clean_manual_command(cmd: &str, args: &[String]) -> Option<String> {
    let base = cmd.rsplit(['/', '\\']).next().unwrap_or(cmd);
    let lower = base.to_ascii_lowercase();
    if lower.ends_with(".par")
        || lower.contains("darwin")
        || lower.contains("linux")
        || lower.contains("windows")
        || lower.contains("aarch64")
        || lower.contains("x86_64")
        || lower.contains("arm64")
    {
        return None;
    }
    if args.is_empty() {
        return None;
    }
    let command = std::iter::once(base.to_owned())
        .chain(args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    Some(bounded(&command))
}

fn normalize_sha256(value: Option<&str>) -> Option<String> {
    let text = value?.trim().to_ascii_lowercase();
    (text.len() == 64 && text.chars().all(|char| char.is_ascii_hexdigit())).then_some(text)
}

fn https_url(value: Option<&str>) -> Option<String> {
    let url = value?.trim();
    url.starts_with("https://").then(|| bounded(url))
}

fn bounded(value: &str) -> String {
    value.chars().take(200).collect()
}

fn registry_agent(id: &str) -> Option<&'static AgentRecord> {
    registry().agents.iter().find(|agent| agent.id == id)
}

fn registry() -> &'static RegistryFile {
    static REGISTRY: std::sync::LazyLock<RegistryFile> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../../../packages/runtime-manifest/registry/acp-registry.json"
        ))
        .expect("official ACP registry")
    });
    &REGISTRY
}

#[derive(Deserialize)]
struct RegistryFile {
    agents: Vec<AgentRecord>,
}

#[derive(Deserialize)]
struct AgentRecord {
    id: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    website: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    distribution: DistributionRecord,
}

#[derive(Default, Deserialize)]
struct DistributionRecord {
    npx: Option<PackageSpec>,
    uvx: Option<PackageSpec>,
    #[serde(default)]
    binary: BTreeMap<String, BinarySpec>,
}

#[derive(Deserialize)]
struct PackageSpec {
    package: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct BinarySpec {
    archive: String,
    cmd: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    sha256: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::ManifestCatalog;

    #[test]
    fn darwin_aarch64_covers_every_brand_engine() {
        let mut missing = Vec::new();
        let mut count = 0;
        for manifest in ManifestCatalog::list() {
            if matches!(manifest.id.as_str(), "peer" | "custom_acp") {
                assert!(
                    plan_for(&manifest.id, "darwin-aarch64").is_none(),
                    "{}",
                    manifest.id
                );
                continue;
            }
            count += 1;
            match plan_for(&manifest.id, "darwin-aarch64") {
                Some(plan) => assert!(plan_is_valid(&plan), "{}", manifest.id),
                None => missing.push(manifest.id.clone()),
            }
        }
        assert_eq!(count, 47, "brand engine count");
        assert!(missing.is_empty(), "missing plans: {missing:?}");
    }

    #[test]
    fn native_clis_prefer_npm_and_antigravity_is_a_verified_binary() {
        let codex = plan_for("codex", "darwin-aarch64").unwrap();
        assert!(
            matches!(codex.kind, PlanKind::Npm { ref package, .. } if package == "@openai/codex")
        );
        assert_eq!(
            codex.manual_command.as_deref(),
            Some("npm install -g @openai/codex")
        );
        let antigravity = plan_for("antigravity_acp", "darwin-aarch64").unwrap();
        match antigravity.kind {
            PlanKind::Binary {
                ref cmd,
                ref sha256,
                ref archive_url,
                ..
            } => {
                assert_eq!(cmd, "./agy_acp_server.par");
                assert!(archive_url.starts_with("https://"));
                assert_eq!(sha256.as_ref().map(String::len), Some(64));
            }
            other => panic!("expected binary, got {other:?}"),
        }
        assert_eq!(antigravity.version, "1.5.2");
        assert!(antigravity.manual_command.is_none());
        let pi = plan_for("pi", "darwin-aarch64").unwrap();
        assert!(matches!(
            pi.kind,
            PlanKind::Npm { ref package, bin: Some(ref name), .. }
                if package == "pi-acp@0.0.35" && name == "pi-acp"
        ));
        let fast = plan_for("fast_agent", "darwin-aarch64").unwrap();
        assert!(
            matches!(fast.kind, PlanKind::Uvx { ref package, .. } if package.contains("fast-agent-acp"))
        );
        assert!(plan_for("peer", "darwin-aarch64").is_none());
        assert!(plan_for("custom_acp", "darwin-aarch64").is_none());
    }

    fn plan_is_valid(plan: &RuntimeInstallPlan) -> bool {
        if plan.version.is_empty() || plan.version.len() > 200 {
            return false;
        }
        match &plan.kind {
            PlanKind::Binary {
                archive_url,
                cmd,
                sha256,
                ..
            } => {
                archive_url.starts_with("https://")
                    && !cmd.is_empty()
                    && sha256.as_ref().is_none_or(|value| {
                        value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit())
                    })
            }
            PlanKind::Npm { package, .. } | PlanKind::Uvx { package, .. } => !package.is_empty(),
        }
    }
}
