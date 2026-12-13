//! Reuse the same official marks as the desktop (runtime-icons/SOURCES.md).
//! Only active execution bindings enter this lookup, never a model family.
use super::*;

macro_rules! registry {
    ($id:expr, $($key:literal),*) => {
        match $id {
            $($key=>include_str!(concat!("../../../desktop/renderer/src/assets/runtime-icons/",$key,".svg")),)*
            _=>peer_svg!("terminal")
        }
    };
}
pub(super) fn mark(binding: &V) -> Option<&'static str> {
    let id = match binding["kind"].as_str()? {
        "codex" => "codex-acp",
        "claude_code" => "claude-acp",
        "acp" => binding["acpProductId"]
            .as_str()
            .or_else(|| binding["manifestId"].as_str())
            .unwrap_or_default(),
        _ => return None,
    }
    .replace('_', "-");
    let key = match id.as_str() {
        "antigravity" => "antigravity-acp",
        "gemini-cli" => "gemini",
        "cursor-agent" => "cursor",
        "codex" => "codex-acp",
        "claude-code" => "claude-acp",
        "pi" => "pi-acp",
        "github-copilot" => "github-copilot-cli",
        "amp" => "amp-acp",
        other => other,
    };
    Some(registry!(
        key,
        "agoragentic-acp",
        "amp-acp",
        "antigravity-acp",
        "auggie",
        "autohand",
        "bob",
        "claude-acp",
        "cline",
        "codebuddy-code",
        "codex-acp",
        "cortex-code",
        "corust-agent",
        "crow-cli",
        "cursor",
        "deepagents",
        "devin",
        "dimcode",
        "dirac",
        "factory-droid",
        "fast-agent",
        "gemini",
        "github-copilot-cli",
        "gitlab-duo",
        "glm-acp-agent",
        "goose",
        "grok-build",
        "harn",
        "junie",
        "kilo",
        "kimchi",
        "kimi",
        "kimi-code",
        "kiro",
        "minimax-code",
        "minion-code",
        "mistral-vibe",
        "muse-code",
        "nova",
        "opencode",
        "opencode-v2",
        "pi-acp",
        "poolside",
        "qoder",
        "qwen-code",
        "sigit",
        "stakpak",
        "vtcode"
    ))
}
#[test]
fn provider_cannot_supply_a_badge() {
    assert!(mark(&serde_json::json!({"kind":"peer","model":"codex"})).is_none());
    assert!(mark(&serde_json::json!({"kind":"acp","acpProductId":"gemini"})).is_some());
}
