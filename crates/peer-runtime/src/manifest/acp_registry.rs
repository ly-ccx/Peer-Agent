//! Official ACP Registry rows projected into the same manifests the TypeScript loader builds.
use peer_protocol::runtime_manifest::*;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const VERSION_REGEX: &str =
    r"(?:^|\s)v?([0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?)(?:\s|$)";
const DEDUPED: &[&str] = &[
    "codex-acp",
    "claude-acp",
    "opencode",
    "opencode-v2",
    "gemini",
    "cursor",
    "kimi",
    "kiro",
    "pi-acp",
    "qwen-code",
];
const PLATFORMS: &[&str] = &[
    "darwin-aarch64",
    "darwin-x86_64",
    "linux-aarch64",
    "linux-x86_64",
    "windows-x86_64",
    "windows-aarch64",
];

#[derive(Deserialize)]
struct Registry {
    version: String,
    agents: Vec<Agent>,
}

#[derive(Deserialize)]
struct Agent {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    distribution: Distribution,
}

#[derive(Default, Deserialize)]
struct Distribution {
    npx: Option<Package>,
    uvx: Option<Package>,
    #[serde(default)]
    binary: BTreeMap<String, Binary>,
}

#[derive(Deserialize)]
struct Package {
    package: String,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Deserialize)]
struct Binary {
    cmd: String,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Default)]
struct Launch {
    command: Option<String>,
    acp: Vec<String>,
}

pub(super) fn display_rank(id: &str) -> i32 {
    const FEATURED: &[&str] = &[
        "codex",
        "claude_code",
        "opencode",
        "cursor_agent",
        "gemini_cli",
        "github_copilot_cli",
        "cline",
        "amp_acp",
        "factory_droid",
        "goose",
        "kilo",
        "kimi_code",
        "qwen_code",
        "glm_acp_agent",
        "minimax_code",
        "codebuddy_code",
        "mistral_vibe",
        "junie",
        "devin",
        "grok_build",
        "antigravity_acp",
        "kiro",
        "pi",
    ];
    if let Some(index) = FEATURED.iter().position(|item| *item == id) {
        return i32::try_from(index).unwrap_or(i32::MAX);
    }
    match id {
        "peer" => 9000,
        "custom_acp" => 10000,
        _ => 1000,
    }
}

pub(super) fn official_manifests(
    reserved: &BTreeSet<String>,
    unix: &[String],
    windows: &[String],
) -> Vec<RuntimeManifest> {
    let registry: Registry = serde_json::from_str(include_str!(
        "../../../../packages/runtime-manifest/registry/acp-registry.json"
    ))
    .expect("invalid embedded ACP registry");
    assert!(!registry.version.trim().is_empty(), "ACP registry version");
    assert!(registry.agents.len() >= 47, "ACP registry snapshot");
    let mut manifests = Vec::new();
    let mut seen = BTreeSet::new();
    for agent in registry.agents {
        if DEDUPED.contains(&agent.id.as_str()) {
            continue;
        }
        let manifest = normalize(&agent, reserved, unix, windows);
        assert!(
            seen.insert(manifest.id.clone()),
            "duplicate {}",
            manifest.id
        );
        manifests.push(manifest);
    }
    manifests
}

fn normalize(
    agent: &Agent,
    reserved: &BTreeSet<String>,
    unix: &[String],
    windows: &[String],
) -> RuntimeManifest {
    let id = manifest_id(&agent.id);
    let display_name = collapse(&agent.name);
    assert!(!display_name.is_empty(), "{} has no name", agent.id);
    let description = collapse(&agent.description);
    let short = if description.is_empty() {
        format!("{display_name} ACP agent")
    } else {
        description
    };
    let mut npx = runner("npx", agent.distribution.npx.as_ref());
    let mut uvx = runner("uvx", agent.distribution.uvx.as_ref());
    let binary = preferred_binary(&agent.distribution.binary);
    let binary_args = binary.map_or(&[][..], |item| item.args.as_slice());
    let extracted = binary.and_then(|item| command_basename(&item.cmd));
    let (binary_names, binary_acp_args) =
        discover_local_binaries(agent, reserved, extracted.as_deref());
    let binary_command = extracted.as_ref().map(|name| {
        let mut parts = vec![name.clone()];
        parts.extend(command_args(binary_args));
        parts.join(" ")
    });
    let install_hint = npx
        .command
        .or(uvx.command)
        .or_else(|| {
            binary_command.map(|command| format!("Install {display_name}. Command: {command}"))
        })
        .unwrap_or_else(|| format!("Install {display_name} from its official distribution."));
    let default_acp_args = if !npx.acp.is_empty() {
        std::mem::take(&mut npx.acp)
    } else if !uvx.acp.is_empty() {
        std::mem::take(&mut uvx.acp)
    } else {
        acp_launch_args(binary_args)
    };
    let installed_candidates = !binary_names.is_empty();
    RuntimeManifest {
        manifest_version: 1,
        icon: id.clone(),
        id,
        display_name,
        short_description: short,
        category: RuntimeCategory::Acp,
        transport: RuntimeTransport::AcpStdio,
        discovery: RuntimeDiscoverySpec {
            binary_names,
            static_dirs_unix: if installed_candidates {
                unix.to_vec()
            } else {
                vec![]
            },
            static_dirs_win: if installed_candidates {
                windows.to_vec()
            } else {
                vec![]
            },
            version_args: vec!["--version".into()],
            version_regex: Some(VERSION_REGEX.into()),
            min_version: None,
            install_hint: Some(install_hint),
            login_hint: Some("Use the agent's native sign-in flow.".into()),
            default_acp_args,
            binary_acp_args,
            windows_npm_entry: None,
        },
        auth_actions: (agent.id == "antigravity-acp").then(|| RuntimeAuthActions {
            login_command: vec!["agy".into(), "login".into()],
            status_command: vec!["agy".into(), "login".into(), "--status".into()],
            config_dir_env: None,
            official_docs_url: "https://antigravity.google/docs/cli".into(),
            interactive_hint: None,
        }),
        auth_modes: vec![RuntimeAuthModeSpec {
            id: RuntimeAuthMode::Byos,
            label: "Native account".into(),
            config_dir_env: None,
            default_config_dir: None,
            gateway_protocol: None,
        }],
        acp_policy: None,
        permission_mapping: RuntimePermissionProjection {
            readonly: "Verified read-only tool set and write denial.".into(),
            ask: "Core approval via ACP permission callbacks.".into(),
            auto_workspace: "ACP callback checks current workspace grants.".into(),
            full_access: "Core approval bridge with Vault exclusions and high-risk gates.".into(),
            legacy: RuntimeLegacyPermissionMapping {
                approve_edits: RuntimePermissionLevel::Ask,
                workspace_write: RuntimePermissionLevel::AutoWorkspace,
            },
        },
        capabilities: RuntimeDeclaredCapabilities {
            direct_chat: true,
            worker_episode: true,
            persistent_thread: true,
            mid_turn_cancel: true,
            approval_bridge: true,
            model_catalog: true,
            usage_accounting: true,
            mcp_injection: true,
            managed_cli_control: false,
            native_browser: false,
        },
        managed_install: None,
        settings_schema: vec![
            RuntimeSettingFieldSpec {
                key: RuntimeSettingKey::BinaryPath,
                field_type: RuntimeSettingType::Path,
                section: RuntimeSettingSection::Overview,
                hot_reload: true,
                sensitive: false,
                env_var: None,
                default: None,
            },
            RuntimeSettingFieldSpec {
                key: RuntimeSettingKey::IdleReleaseMinutes,
                field_type: RuntimeSettingType::Number,
                section: RuntimeSettingSection::Diagnostics,
                hot_reload: true,
                sensitive: false,
                env_var: None,
                default: Some(RuntimeSettingDefault::Number(IDLE_RELEASE_MINUTES.into())),
            },
        ],
    }
}

/// Local executable and the ACP arguments that belong only to that executable.
/// `None` means the manifest default applies. Bare TUI binaries (`amp`, `vibe`)
/// are omitted so discovery starts the registry adapter instead of an interactive CLI.
fn native_cli_rules(id: &str) -> &'static [(&'static str, Option<&'static [&'static str]>)] {
    match id {
        "antigravity-acp" => &[("agy", Some(&["acp"]))],
        "github-copilot-cli" => &[("copilot", None)],
        "gitlab-duo" => &[("duo", None)],
        "poolside" => &[("pool", None)],
        "codebuddy-code" => &[("codebuddy", None)],
        "dirac" => &[("dirac", None)],
        "grok-build" => &[("grok", None)],
        "factory-droid" => &[("droid", None)],
        "qoder" => &[("qodercli", None)],
        "cline" => &[("cline", None)],
        "goose" => &[("goose", None)],
        "kilo" => &[("kilo", None)],
        "junie" => &[("junie", None)],
        "minimax-code" => &[("minimax-code", None), ("code-acp", None)],
        _ => &[],
    }
}

fn discover_local_binaries(
    agent: &Agent,
    reserved: &BTreeSet<String>,
    extracted: Option<&str>,
) -> (Vec<String>, BTreeMap<String, Vec<String>>) {
    let mut binary_names = Vec::new();
    let mut binary_acp_args = BTreeMap::new();
    for (name, per_binary) in native_cli_rules(&agent.id) {
        if !accept_binary(&mut binary_names, name, reserved) {
            continue;
        }
        let Some(args) = *per_binary else {
            continue;
        };
        let owned = acp_launch_args(&args.iter().copied().map(str::to_owned).collect::<Vec<_>>());
        if !owned.is_empty() {
            binary_acp_args.insert((*name).to_owned(), owned);
        }
    }
    if let Some(name) = extracted {
        accept_binary(&mut binary_names, name, reserved);
    }
    for package in [
        agent.distribution.npx.as_ref(),
        agent.distribution.uvx.as_ref(),
    ] {
        let Some(package) = package else {
            continue;
        };
        if let Some(name) = package_cli_name(&package.package, reserved) {
            accept_binary(&mut binary_names, &name, reserved);
        }
    }
    (binary_names, binary_acp_args)
}

fn accept_binary(names: &mut Vec<String>, name: &str, reserved: &BTreeSet<String>) -> bool {
    if !binary_token(name)
        || reserved.contains(name)
        || names.iter().any(|existing| existing == name)
    {
        return false;
    }
    names.push(name.to_owned());
    true
}

/// Basename of an npx/uvx package, after the version suffix, when it is safe to
/// search for as a locally installed executable.
fn package_cli_name(package: &str, reserved: &BTreeSet<String>) -> Option<String> {
    if !command_token(package) {
        return None;
    }
    let name = package_base_name(package)?;
    if !binary_token(&name) || reserved.contains(&name) || generic_binary_name(&name) {
        return None;
    }
    Some(name)
}

fn package_base_name(package: &str) -> Option<String> {
    let rest = if let Some(scoped) = package.strip_prefix('@') {
        scoped.split_once('/')?.1
    } else {
        package
    };
    let name = rest
        .split(['@', '=', '>', '<', '~', '^'])
        .next()
        .unwrap_or("");
    (!name.is_empty()).then(|| name.to_owned())
}

fn generic_binary_name(name: &str) -> bool {
    matches!(
        name,
        "cli"
            | "agent"
            | "code"
            | "mcp"
            | "acp"
            | "app"
            | "bin"
            | "run"
            | "tool"
            | "ai"
            | "node"
            | "python"
            | "python3"
            | "npx"
            | "uvx"
    )
}

fn runner(kind: &str, package: Option<&Package>) -> Launch {
    let Some(package) = package.filter(|spec| command_token(&spec.package)) else {
        return Launch::default();
    };
    let hinted = command_args(&package.args);
    let mut parts = if kind == "npx" {
        vec!["npx", "-y", package.package.as_str()]
    } else {
        vec!["uvx", package.package.as_str()]
    };
    parts.extend(hinted.iter().map(String::as_str));
    Launch {
        command: Some(parts.join(" ")),
        acp: acp_launch_args(&package.args),
    }
}

/// Same archive on every OS. Host-only placeholders never enter the static catalog.
fn preferred_binary(binary: &BTreeMap<String, Binary>) -> Option<&Binary> {
    PLATFORMS
        .iter()
        .find_map(|key| binary.get(*key))
        .or_else(|| binary.values().next())
}

fn acp_launch_args(args: &[String]) -> Vec<String> {
    let kept = command_args(args);
    if (1..=8).contains(&kept.len()) {
        kept
    } else {
        Vec::new()
    }
}

fn command_args(args: &[String]) -> Vec<String> {
    let kept: Vec<String> = args
        .iter()
        .filter(|arg| !arg.starts_with("--uid="))
        .cloned()
        .collect();
    if kept.iter().all(|arg| command_token(arg)) {
        kept
    } else {
        Vec::new()
    }
}

fn command_token(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|char| char.is_ascii_alphanumeric() || "@._+:/=,-".contains(char))
}

fn command_basename(cmd: &str) -> Option<String> {
    let base = cmd.rsplit(['/', '\\']).next().unwrap_or("");
    let name = if base.len() > 4 && base.as_bytes()[base.len() - 4..].eq_ignore_ascii_case(b".exe")
    {
        &base[..base.len() - 4]
    } else {
        base
    };
    binary_token(name).then(|| name.to_owned())
}

fn binary_token(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if name == "npx" || name == "uvx" || !first.is_ascii_alphanumeric() {
        return false;
    }
    if !name
        .chars()
        .all(|char| char.is_ascii_alphanumeric() || matches!(char, '_' | '.' | '-'))
    {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    if [
        "darwin", "linux", "windows", "aarch64", "x86_64", "arm64", "musl",
    ]
    .iter()
    .any(|token| lower.contains(token))
    {
        return false;
    }
    let bytes = name.as_bytes();
    !bytes
        .windows(3)
        .any(|window| window[0].is_ascii_digit() && window[1] == b'.' && window[2].is_ascii_digit())
}

fn manifest_id(id: &str) -> String {
    let converted = id.replace('-', "_");
    assert!(
        (1..=64).contains(&converted.len())
            && converted.starts_with(|char: char| char.is_ascii_lowercase())
            && converted
                .chars()
                .all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '_'),
        "invalid ACP registry id {id}"
    );
    converted
}

fn collapse(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}
