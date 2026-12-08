//! Official ACP Registry rows projected into the same manifests the TypeScript loader builds.
use peer_protocol::runtime_manifest::*;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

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
    distribution: Map<String, Value>,
}

struct Launch {
    command: Option<String>,
    acp: Option<String>,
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
    let npx = runner("npx", agent.distribution.get("npx"));
    let uvx = runner("uvx", agent.distribution.get("uvx"));
    let binary = agent
        .distribution
        .get("binary")
        .and_then(Value::as_object)
        .and_then(preferred_binary);
    let binary_args = binary.map(read_args).unwrap_or_default();
    let extracted = binary
        .and_then(|entry| entry.get("cmd"))
        .and_then(Value::as_str)
        .and_then(command_basename);
    let mut binary_names = Vec::new();
    for name in known_cli(&agent.id)
        .iter()
        .copied()
        .map(str::to_owned)
        .chain(extracted.clone())
    {
        if binary_token(&name) && !reserved.contains(&name) && !binary_names.contains(&name) {
            binary_names.push(name);
        }
    }
    let hinted = command_args(&binary_args);
    let binary_command = extracted.as_ref().map(|name| {
        let mut parts = vec![name.clone()];
        parts.extend(hinted);
        parts.join(" ")
    });
    let install_hint = npx.command.clone().or(uvx.command.clone()).or_else(|| {
        binary_command.map(|command| format!("Install {display_name}. Command: {command}"))
    });
    let install_hint = install_hint
        .unwrap_or_else(|| format!("Install {display_name} from its official distribution."));
    let default_acp = npx.acp.or(uvx.acp).or_else(|| single_acp(&binary_args));
    let discovered = !binary_names.is_empty();
    let value = serde_json::json!({
        "manifestVersion": 1,
        "id": id,
        "displayName": display_name,
        "shortDescription": short,
        "icon": id,
        "category": "acp",
        "transport": "acp_stdio",
        "discovery": {
            "binaryNames": binary_names,
            "staticDirsUnix": if discovered { unix } else { &[] },
            "staticDirsWin": if discovered { windows } else { &[] },
            "versionArgs": ["--version"],
            "versionRegex": VERSION_REGEX,
            "installHint": install_hint,
            "loginHint": "Use the agent's native sign-in flow.",
            "defaultAcpArgs": default_acp.map(|arg| vec![arg]).unwrap_or_default(),
        },
        "authModes": [{ "id": "byos", "label": "Native account" }],
        "permissionMapping": {
            "readonly": "Verified read-only tool set and write denial.",
            "ask": "Core approval via ACP permission callbacks.",
            "auto_workspace": "ACP callback checks current workspace grants.",
            "full_access": "Core approval bridge with Vault exclusions and high-risk gates.",
            "legacy": { "approve_edits": "ask", "workspace_write": "auto_workspace" }
        },
        "capabilities": {
            "directChat": true,
            "workerEpisode": true,
            "persistentThread": true,
            "midTurnCancel": true,
            "approvalBridge": true,
            "modelCatalog": true,
            "usageAccounting": true,
            "mcpInjection": true,
            "nativeBrowser": false
        },
        "settingsSchema": [
            { "key": "binaryPath", "type": "path", "section": "overview", "hotReload": true, "sensitive": false },
            { "key": "idleReleaseMinutes", "type": "number", "section": "diagnostics", "hotReload": true, "sensitive": false, "default": 60 }
        ]
    });
    serde_json::from_value(value).unwrap_or_else(|error| panic!("{id}: {error}"))
}

fn known_cli(id: &str) -> &'static [&'static str] {
    match id {
        "github-copilot-cli" => &["copilot"],
        "cline" => &["cline"],
        "goose" => &["goose"],
        "amp-acp" => &["amp"],
        "kilo" => &["kilo"],
        "factory-droid" => &["droid"],
        "mistral-vibe" => &["vibe"],
        "junie" => &["junie"],
        _ => &[],
    }
}

fn runner(kind: &str, value: Option<&Value>) -> Launch {
    let Some(value) = value else {
        return Launch {
            command: None,
            acp: None,
        };
    };
    let Some(package) = value.get("package").and_then(Value::as_str) else {
        return Launch {
            command: None,
            acp: None,
        };
    };
    if !command_token(package) {
        return Launch {
            command: None,
            acp: None,
        };
    }
    let args = read_args(value);
    let mut parts = if kind == "npx" {
        vec!["npx".to_owned(), "-y".to_owned(), package.to_owned()]
    } else {
        vec!["uvx".to_owned(), package.to_owned()]
    };
    parts.extend(command_args(&args));
    Launch {
        command: Some(parts.join(" ")),
        acp: single_acp(&args),
    }
}

fn preferred_binary(binary: &Map<String, Value>) -> Option<&Value> {
    PLATFORMS
        .iter()
        .find_map(|key| binary.get(*key))
        .or_else(|| {
            let mut keys: Vec<_> = binary.keys().collect();
            keys.sort();
            keys.first().and_then(|key| binary.get(*key))
        })
}

fn read_args(value: &Value) -> Vec<String> {
    value
        .get("args")
        .and_then(Value::as_array)
        .map(|args| {
            args.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn single_acp(args: &[String]) -> Option<String> {
    match args {
        [arg] if matches!(arg.as_str(), "acp" | "--acp" | "--experimental-acp") => {
            Some(arg.clone())
        }
        _ => None,
    }
}

fn command_args(args: &[String]) -> Vec<String> {
    if args.iter().all(|arg| command_token(arg)) {
        args.to_vec()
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
    let name = if base.len() > 4 && base[base.len() - 4..].eq_ignore_ascii_case(".exe") {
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
