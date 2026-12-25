//! Channel descriptors, service templates, and channel/wire resolution for LLM
//! configuration management, connectivity checks, and model catalog discovery.
use super::channel;
use crate::model::wire::Wire;
use serde_json::{Map, Value, json};
use std::sync::OnceLock;

pub const CHATGPT_SUBSCRIPTION_NAME: &str = "ChatGPT 订阅";
pub const CHATGPT_SUBSCRIPTION_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";
pub const GROK_OFFICIAL_NAME: &str = "Grok 官方";
pub const GROK_SUBSCRIPTION_BASE_URL: &str = "https://cli-chat-proxy.grok.com/v1";
pub const DEEPSEEK_ANTHROPIC_BASE_URL: &str = "https://api.deepseek.com/anthropic";
pub const DEEPSEEK_OPENAI_BASE_URL: &str = "https://api.deepseek.com";

const EFFORT_ORDER: &[&str] = &[
    "off",
    "low",
    "medium",
    "default",
    "high",
    "xhigh",
    "max",
    "ultra",
    "persistent",
];

fn channel_registry() -> &'static Value {
    static DATA: OnceLock<Value> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../packages/protocol/contracts/native-cli/model-channel-registry.json"
        ))
        .expect("verified channel contract")
    })
}

fn oauth_registry() -> &'static Value {
    static DATA: OnceLock<Value> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../packages/protocol/contracts/native-cli/model-oauth-registry.json"
        ))
        .expect("verified model oauth contract")
    })
}

pub fn default_subscription_model() -> &'static str {
    oauth_registry()["defaultSubscriptionModel"]
        .as_str()
        .unwrap_or("gpt-6.2-astra")
}

pub fn subscription_catalog_entries() -> &'static [Value] {
    oauth_registry()["subscriptionCatalog"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

pub fn subscription_model_metadata(model: &str) -> Option<&'static Value> {
    subscription_catalog_entries()
        .iter()
        .find(|entry| entry["id"].as_str() == Some(model))
}

pub fn resolve_subscription_context_window(
    metadata: Option<&Value>,
    values: Option<&Value>,
) -> Option<u64> {
    let metadata = metadata?;
    let def = metadata["modelOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|opt| opt["id"] == "contextTier" && opt["kind"] == "select");
    let Some(def) = def else {
        return metadata["contextWindow"].as_u64();
    };
    let selected = values
        .and_then(|v| v.get("contextTier"))
        .filter(|v| !v.is_null())
        .unwrap_or(&def["defaultValue"]);
    let choices = def["choices"].as_array()?;
    let eq = |a: &Value, b: &Value| {
        if a.is_number() && b.is_number() {
            a.as_f64() == b.as_f64()
        } else {
            a == b
        }
    };
    let choice = choices
        .iter()
        .find(|c| eq(&c["value"], selected))
        .or_else(|| {
            choices
                .iter()
                .find(|c| eq(&c["value"], &def["defaultValue"]))
        })
        .or_else(|| choices.first());
    choice
        .and_then(|c| c["contextWindow"].as_u64())
        .or_else(|| metadata["contextWindow"].as_u64())
}

pub fn normalize_channel_id(channel_id: &str) -> &str {
    match channel_id.trim() {
        "opencode-go-openai" | "opencode-go-anthropic" => "opencode-go",
        other => other,
    }
}

/// Returns `true` only for the `ollama` channel targeting a strict local loopback endpoint
/// (`127.0.0.1` / `localhost` / `::1`) or default loopback when `base_url` is unset (ADR 37 Item #758).
pub fn is_local_no_auth_channel(channel_id: &str, base_url: Option<&str>) -> bool {
    if normalize_channel_id(channel_id) != "ollama" {
        return false;
    }
    let Some(raw) = base_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    reqwest::Url::parse(raw).ok().is_some_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && matches!(
                u.host_str(),
                Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
            )
    })
}

pub fn legacy_provider_for_wire(wire: &str) -> &'static str {
    if wire == "anthropic-messages" {
        "anthropic"
    } else {
        "openai"
    }
}

pub fn is_oauth_auth_method(auth_method: &str) -> bool {
    matches!(auth_method, "oauth_chatgpt" | "oauth_grok")
}

pub fn normalize_auth_method(value: Option<&str>) -> &'static str {
    match value {
        Some("oauth_chatgpt") => "oauth_chatgpt",
        Some("oauth_grok") => "oauth_grok",
        _ => "api_key",
    }
}

/// ADR 136: retired providers (Qoder model channel, Gemini OAuth/Code Assist)
/// are rejected fail-closed with stable codes matching the legacy desktop contract.
pub fn retired_model_config_code(row: &Value) -> Option<&'static str> {
    let field = |name: &str| {
        row.get(name)
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default()
    };
    if ["channelId", "provider", "providerType"]
        .iter()
        .any(|name| field(name) == "qoder")
        || ["wire", "wireOverride", "resolvedWire"]
            .iter()
            .any(|name| field(name) == "qoder-private")
    {
        return Some("unsupported_provider");
    }
    if row
        .get("baseUrl")
        .and_then(Value::as_str)
        .and_then(|url| reqwest::Url::parse(url).ok())
        .is_some_and(|url| url.host_str() == Some("cloudcode-pa.googleapis.com"))
    {
        return Some("unsupported_provider");
    }
    if matches!(
        field("authMethod").as_str(),
        "qoder_local_auth" | "local_cli" | "oauth_google"
    ) {
        return Some("unsupported_auth_method");
    }
    None
}

pub fn infer_channel_id(config: &Value) -> String {
    if let Some(id) = config
        .get("channelId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return id.to_owned();
    }
    match config.get("authMethod").and_then(Value::as_str) {
        Some("oauth_chatgpt") => "openai".to_owned(),
        Some("oauth_grok") => "grok".to_owned(),
        _ if config.get("provider").and_then(Value::as_str) == Some("anthropic") => {
            "anthropic".to_owned()
        }
        _ => "openai-compatible".to_owned(),
    }
}

fn channel_label(id: &str) -> &'static str {
    match id {
        "openai" => "OpenAI 官方",
        "anthropic" => "Anthropic 官方",
        "deepseek" => "DeepSeek 官方",
        "glm-coding-plan-cn" => "GLM Coding Plan 国区",
        "glm-coding-plan-global" => "GLM Coding Plan 国际区",
        "kimi-coding-plan" => "Kimi Coding Plan",
        "moonshot" => "Moonshot",
        "minimax-cn" => "MiniMax（国区）",
        "minimax-global" => "MiniMax（国际区）",
        "volcengine-ark" => "Volcengine Ark",
        "xiaomi-mimo" => "Xiaomi MiMo",
        "xiaomi-mimo-token-plan" => "Xiaomi MiMo Token Plan",
        "aliyun-bailian" => "Aliyun Bailian Coding Plan",
        "opencode-go" => "OpenCode Go",
        "openrouter" => "OpenRouter",
        "openai-compatible" => "OpenAI 兼容",
        "anthropic-compatible" => "Anthropic 兼容",
        "google-ai" => "Google AI / Gemini",
        "grok" => GROK_OFFICIAL_NAME,
        "ollama" => "本机 Ollama",
        _ => "",
    }
}

pub fn channels_list() -> Vec<Value> {
    static CHANNELS: OnceLock<Vec<Value>> = OnceLock::new();
    CHANNELS
        .get_or_init(|| {
            channel_registry()["descriptors"]
                .as_array()
                .expect("descriptors array")
                .iter()
                .map(|raw| {
                    let mut entry = raw.as_object().cloned().unwrap_or_default();
                    let id = entry
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let default_wire = entry
                        .get("defaultWire")
                        .and_then(Value::as_str)
                        .unwrap_or("openai-chat")
                        .to_owned();
                    entry.insert("label".into(), json!(channel_label(&id)));
                    entry.insert(
                        "legacyProvider".into(),
                        json!(legacy_provider_for_wire(&default_wire)),
                    );
                    if id == "deepseek" {
                        entry.insert(
                            "modelCatalog".into(),
                            json!({
                                "wire": "openai-chat",
                                "baseUrl": DEEPSEEK_OPENAI_BASE_URL,
                            }),
                        );
                    }
                    Value::Object(entry)
                })
                .collect()
        })
        .clone()
}

pub fn get_channel_descriptor(channel_id: &str) -> Option<Value> {
    let normalized = normalize_channel_id(channel_id);
    channels_list()
        .into_iter()
        .find(|d| d["id"].as_str() == Some(normalized) || d["id"].as_str() == Some(channel_id))
}

pub fn defaults_for_channel(channel_id: &str) -> (String, String) {
    let descriptor = get_channel_descriptor(channel_id)
        .or_else(|| get_channel_descriptor("openai-compatible"))
        .expect("openai-compatible descriptor");
    (
        descriptor["defaults"]["baseUrl"]
            .as_str()
            .unwrap_or("https://api.openai.com/v1")
            .to_owned(),
        descriptor["defaults"]["model"]
            .as_str()
            .unwrap_or("gpt-4o")
            .to_owned(),
    )
}

pub fn service_templates_list() -> Vec<Value> {
    static TEMPLATES: OnceLock<Vec<Value>> = OnceLock::new();
    TEMPLATES
        .get_or_init(|| {
            vec![
                json!({
                    "id": "openai-api",
                    "brand": "OpenAI",
                    "title": "OpenAI",
                    "description": "官方 API Key 直连 · 无需订阅登录",
                    "accessCategory": "official_api",
                    "supportTier": "native",
                    "channelId": "openai",
                    "authMethod": "api_key",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-chat",
                    "defaults": { "baseUrl": "https://api.openai.com/v1", "model": "gpt-4o", "hideBaseUrlByDefault": true },
                    "searchAliases": ["openai", "gpt", "chatgpt api"],
                    "tags": ["原生适配", "API Key"],
                }),
                json!({
                    "id": "openai-chatgpt",
                    "brand": "OpenAI",
                    "title": "ChatGPT 订阅 / Codex 账号",
                    "description": "使用 ChatGPT Plus/Pro 订阅登录，无需 API Key",
                    "accessCategory": "oauth",
                    "supportTier": "native",
                    "channelId": "openai",
                    "authMethod": "oauth_chatgpt",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-responses",
                    "defaults": { "baseUrl": CHATGPT_SUBSCRIPTION_BASE_URL, "model": "gpt-5.3-codex", "hideBaseUrlByDefault": true },
                    "searchAliases": ["chatgpt", "codex", "subscription", "订阅"],
                    "tags": ["授权登录", "原生适配"],
                }),
                json!({
                    "id": "anthropic-api",
                    "brand": "Anthropic",
                    "title": "Anthropic",
                    "description": "Anthropic 官方 API",
                    "accessCategory": "official_api",
                    "supportTier": "native",
                    "channelId": "anthropic",
                    "authMethod": "api_key",
                    "legacyProvider": "anthropic",
                    "defaultWire": "anthropic-messages",
                    "defaults": { "baseUrl": "https://api.anthropic.com", "model": "claude-sonnet-4-20250514", "hideBaseUrlByDefault": true },
                    "searchAliases": ["claude", "anthropic"],
                    "tags": ["原生适配", "API Key"],
                }),
                json!({
                    "id": "deepseek-api",
                    "brand": "DeepSeek",
                    "title": "DeepSeek",
                    "description": "DeepSeek 官方 Anthropic 兼容 API（思考强度 low/high/max）",
                    "accessCategory": "official_api",
                    "supportTier": "verified",
                    "channelId": "deepseek",
                    "authMethod": "api_key",
                    "legacyProvider": "anthropic",
                    "defaultWire": "anthropic-messages",
                    "defaults": { "baseUrl": DEEPSEEK_ANTHROPIC_BASE_URL, "model": "deepseek-chat", "hideBaseUrlByDefault": true },
                    "searchAliases": ["deepseek", "深度求索"],
                    "tags": ["官方 API", "API Key", "Anthropic 兼容"],
                }),
                json!({
                    "id": "glm-coding-plan-cn",
                    "brand": "智谱 GLM",
                    "title": "GLM Coding Plan（国区）",
                    "description": "智谱 Coding Plan 国区 · open.bigmodel.cn Anthropic 兼容端点",
                    "accessCategory": "third_party",
                    "supportTier": "verified",
                    "channelId": "glm-coding-plan-cn",
                    "authMethod": "api_key",
                    "legacyProvider": "anthropic",
                    "defaultWire": "anthropic-messages",
                    "defaults": { "baseUrl": "https://open.bigmodel.cn/api/anthropic", "model": "glm-4.7", "hideBaseUrlByDefault": true },
                    "searchAliases": ["glm", "zhipu", "智谱", "coding plan", "bigmodel", "国区"],
                    "tags": ["Coding Plan", "国区"],
                    "knownLimitations": ["套餐模型范围与额度以智谱 Coding Plan 为准；国区与国际区 Key/端点不可混用"],
                }),
                json!({
                    "id": "glm-coding-plan-global",
                    "brand": "智谱 GLM",
                    "title": "GLM Coding Plan（国际区）",
                    "description": "GLM Coding Plan 国际区 · api.z.ai Anthropic 兼容端点",
                    "accessCategory": "third_party",
                    "supportTier": "verified",
                    "channelId": "glm-coding-plan-global",
                    "authMethod": "api_key",
                    "legacyProvider": "anthropic",
                    "defaultWire": "anthropic-messages",
                    "defaults": { "baseUrl": "https://api.z.ai/api/anthropic", "model": "glm-4.7", "hideBaseUrlByDefault": true },
                    "searchAliases": ["glm", "zhipu", "z.ai", "coding plan", "international", "国际区"],
                    "tags": ["Coding Plan", "国际区"],
                    "knownLimitations": ["套餐模型范围与额度以 GLM Coding Plan 为准；国区与国际区 Key/端点不可混用"],
                }),
                json!({
                    "id": "kimi-coding-plan",
                    "brand": "Kimi",
                    "title": "Kimi Coding Plan",
                    "description": "Kimi 编程计划 API · 官方 Coding 端点（api.kimi.com/coding）",
                    "accessCategory": "third_party",
                    "supportTier": "verified",
                    "channelId": "kimi-coding-plan",
                    "authMethod": "api_key",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-chat",
                    "defaults": { "baseUrl": "https://api.kimi.com/coding/v1", "model": "k3", "hideBaseUrlByDefault": true },
                    "searchAliases": ["kimi", "coding plan", "moonshot", "k3", "kimi code", "编程计划"],
                    "tags": ["Coding Plan", "套餐"],
                    "knownLimitations": [
                        "必须使用 Kimi Code / Coding Plan 专属 API Key，与 api.moonshot.cn 开放平台 Key 不可混用",
                        "默认 OpenAI 兼容端点：https://api.kimi.com/coding/v1；Anthropic 兼容可改 https://api.kimi.com/coding/",
                        "可选模型：k3 / k3-256k / k3-turbo / k3-turbo-highspeed 等，以官方文档为准",
                    ],
                }),
                json!({
                    "id": "moonshot-api",
                    "brand": "Moonshot",
                    "title": "Moonshot",
                    "description": "月之暗面 API · OpenAI 兼容（国区 moonshot.cn）",
                    "accessCategory": "third_party",
                    "supportTier": "verified",
                    "channelId": "moonshot",
                    "authMethod": "api_key",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-chat",
                    "defaults": { "baseUrl": "https://api.moonshot.cn/v1", "model": "kimi-k3", "hideBaseUrlByDefault": true },
                    "searchAliases": ["moonshot", "kimi", "月之暗面", "k3"],
                    "tags": ["套餐/API", "国区"],
                    "knownLimitations": ["OpenAI 兼容；国际用户可改 baseUrl 为 https://api.moonshot.ai/v1"],
                }),
                json!({
                    "id": "minimax-cn",
                    "brand": "MiniMax",
                    "title": "MiniMax（CN）",
                    "description": "MiniMax 编程套餐 — 中国区（Anthropic 兼容）",
                    "accessCategory": "third_party",
                    "supportTier": "verified",
                    "channelId": "minimax-cn",
                    "authMethod": "api_key",
                    "legacyProvider": "anthropic",
                    "defaultWire": "anthropic-messages",
                    "defaults": { "baseUrl": "https://api.minimaxi.com/anthropic", "model": "MiniMax-M3", "hideBaseUrlByDefault": true },
                    "searchAliases": ["minimax", "minimaxi", "国区", "coding", "token plan"],
                    "tags": ["Coding Plan", "国区"],
                    "knownLimitations": [
                        "国区与国际区 Key/端点不可混用",
                        "Token Plan 请使用订阅 Key；按量付费使用普通 API Key",
                    ],
                }),
                json!({
                    "id": "minimax-global",
                    "brand": "MiniMax",
                    "title": "MiniMax（Global）",
                    "description": "MiniMax 编程套餐 — 国际区（Anthropic 兼容）",
                    "accessCategory": "third_party",
                    "supportTier": "verified",
                    "channelId": "minimax-global",
                    "authMethod": "api_key",
                    "legacyProvider": "anthropic",
                    "defaultWire": "anthropic-messages",
                    "defaults": { "baseUrl": "https://api.minimax.io/anthropic", "model": "MiniMax-M3", "hideBaseUrlByDefault": true },
                    "searchAliases": ["minimax", "global", "international", "coding", "token plan"],
                    "tags": ["Coding Plan", "国际区"],
                    "knownLimitations": [
                        "国区与国际区 Key/端点不可混用",
                        "Token Plan 请使用订阅 Key；按量付费使用普通 API Key",
                    ],
                }),
                json!({
                    "id": "volcengine-ark",
                    "brand": "Volcengine",
                    "title": "Volcengine Ark",
                    "description": "字节火山方舟 Coding Plan — 豆包、GLM、DeepSeek 等",
                    "accessCategory": "third_party",
                    "supportTier": "verified",
                    "channelId": "volcengine-ark",
                    "authMethod": "api_key",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-chat",
                    "defaults": { "baseUrl": "https://ark.cn-beijing.volces.com/api/v3", "model": "doubao-seed-1-6", "hideBaseUrlByDefault": true },
                    "searchAliases": ["volcengine", "ark", "火山", "方舟", "doubao", "豆包", "coding plan"],
                    "tags": ["Coding Plan"],
                    "knownLimitations": [
                        "model 请填写方舟控制台中的推理接入点 ID 或模型名",
                        "Coding Plan 请使用套餐对应的个人版 API Key",
                    ],
                }),
                json!({
                    "id": "xiaomi-mimo",
                    "brand": "Xiaomi MiMo",
                    "title": "Xiaomi MiMo",
                    "description": "小米 MiMo 按量付费 — MiMo-V2.5-Pro",
                    "accessCategory": "third_party",
                    "supportTier": "verified",
                    "channelId": "xiaomi-mimo",
                    "authMethod": "api_key",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-chat",
                    "defaults": { "baseUrl": "https://api.xiaomimimo.com/v1", "model": "mimo-v2.5-pro", "hideBaseUrlByDefault": true },
                    "searchAliases": ["xiaomi", "mimo", "小米", "按量"],
                    "tags": ["按量付费"],
                    "knownLimitations": [
                        "按量付费 Key 前缀 sk-；勿与 Token Plan 端点混用",
                        "也支持 Anthropic 兼容：https://api.xiaomimimo.com/anthropic",
                    ],
                }),
                json!({
                    "id": "xiaomi-mimo-token-plan",
                    "brand": "Xiaomi MiMo",
                    "title": "Xiaomi MiMo Token Plan",
                    "description": "小米 MiMo Token Plan 订阅套餐 — MiMo-V2.5-Pro",
                    "accessCategory": "third_party",
                    "supportTier": "verified",
                    "channelId": "xiaomi-mimo-token-plan",
                    "authMethod": "api_key",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-chat",
                    "defaults": { "baseUrl": "https://token-plan-cn.xiaomimimo.com/v1", "model": "mimo-v2.5-pro", "hideBaseUrlByDefault": true },
                    "searchAliases": ["xiaomi", "mimo", "token plan", "小米", "订阅"],
                    "tags": ["Token Plan"],
                    "knownLimitations": [
                        "Token Plan Key 前缀 tp-；Base URL 与按量付费不同",
                        "也支持 Anthropic 兼容：https://token-plan-cn.xiaomimimo.com/anthropic",
                    ],
                }),
                json!({
                    "id": "aliyun-bailian",
                    "brand": "Aliyun Bailian",
                    "title": "Aliyun Bailian",
                    "description": "阿里云百炼 Coding Plan — 通义千问、GLM、Kimi 等",
                    "accessCategory": "third_party",
                    "supportTier": "verified",
                    "channelId": "aliyun-bailian",
                    "authMethod": "api_key",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-chat",
                    "defaults": { "baseUrl": "https://coding.dashscope.aliyuncs.com/v1", "model": "qwen3-coder-plus", "hideBaseUrlByDefault": true },
                    "searchAliases": ["bailian", "aliyun", "dashscope", "百炼", "coding plan", "qwen"],
                    "tags": ["Coding Plan"],
                    "knownLimitations": [
                        "必须使用 Coding Plan 专属 API Key（sk-sp-）与 coding.dashscope 端点",
                        "与按量计费 sk- / dashscope.aliyuncs.com 不互通",
                        "也支持 Anthropic 兼容：https://coding.dashscope.aliyuncs.com/apps/anthropic",
                    ],
                }),
                json!({
                    "id": "opencode-go",
                    "brand": "OpenCode",
                    "title": "OpenCode Go",
                    "description": "OpenCode Go 订阅 — 单一入口，按模型自动分流协议",
                    "accessCategory": "third_party",
                    "supportTier": "verified",
                    "channelId": "opencode-go",
                    "authMethod": "api_key",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-responses",
                    "defaults": { "baseUrl": "https://opencode.ai/zen/go/v1", "model": "gpt-5.6-luna", "hideBaseUrlByDefault": true },
                    "searchAliases": ["opencode", "zen", "go", "gpt", "luna", "claude", "minimax"],
                    "tags": ["订阅"],
                    "knownLimitations": [
                        "单一订阅入口；协议按模型自动选择（可手动 wireOverride）",
                        "Go 端点：https://opencode.ai/zen/go/v1（非 Zen 按量 /zen/v1）",
                        "默认 / GPT / Grok 等走 Responses：/zen/go/v1/responses",
                        "Claude 走 Anthropic Messages：/zen/go/v1/messages",
                        "在 opencode.ai 登录后复制 API Key；模型列表见 /zen/go/v1/models",
                    ],
                }),
                json!({
                    "id": "google-ai-api",
                    "brand": "Google",
                    "title": "Google AI / Gemini",
                    "description": "Gemini 官方 API Key",
                    "accessCategory": "official_api",
                    "supportTier": "verified",
                    "channelId": "google-ai",
                    "authMethod": "api_key",
                    "legacyProvider": "openai",
                    "defaultWire": "gemini",
                    "defaults": { "baseUrl": "https://generativelanguage.googleapis.com/v1beta", "model": "gemini-2.5-pro", "hideBaseUrlByDefault": true },
                    "searchAliases": ["gemini", "google", "google ai"],
                    "tags": ["验证兼容", "API Key"],
                }),
                json!({
                    "id": "grok-oauth",
                    "brand": "xAI",
                    "title": GROK_OFFICIAL_NAME,
                    "description": "登录 Grok 账号使用官方订阅通道",
                    "accessCategory": "oauth",
                    "supportTier": "verified",
                    "channelId": "grok",
                    "authMethod": "oauth_grok",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-chat",
                    "defaults": { "baseUrl": GROK_SUBSCRIPTION_BASE_URL, "model": "grok-code", "hideBaseUrlByDefault": true },
                    "searchAliases": ["grok", "xai"],
                    "tags": ["授权登录"],
                }),
                json!({
                    "id": "openrouter-api",
                    "brand": "OpenRouter",
                    "title": "OpenRouter",
                    "description": "OpenRouter 官方 API，一个 Key 路由多家模型",
                    "accessCategory": "third_party",
                    "supportTier": "verified",
                    "channelId": "openrouter",
                    "authMethod": "api_key",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-chat",
                    "defaults": { "baseUrl": "https://openrouter.ai/api/v1", "model": "openai/gpt-4o", "hideBaseUrlByDefault": true },
                    "searchAliases": ["openrouter", "open router"],
                    "tags": ["第三方"],
                }),
                json!({
                    "id": "ollama-local",
                    "brand": "Ollama",
                    "title": "本机 Ollama",
                    "description": "本机回环直连，无需 API Key",
                    "accessCategory": "custom_compatible",
                    "supportTier": "native",
                    "channelId": "ollama",
                    "authMethod": "api_key",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-chat",
                    "defaults": { "baseUrl": "http://127.0.0.1:11434/v1", "model": "qwen3-coder:30b", "hideBaseUrlByDefault": false },
                    "searchAliases": ["ollama", "local", "本地", "本机"],
                    "tags": ["本机免密", "本地模型"],
                }),
                json!({
                    "id": "openai-compatible",
                    "brand": "OpenAI Compatible",
                    "title": "OpenAI 兼容",
                    "description": "自定义 OpenAI 兼容地址 · 不保证全部高级能力",
                    "accessCategory": "custom_compatible",
                    "supportTier": "custom",
                    "channelId": "openai-compatible",
                    "authMethod": "api_key",
                    "legacyProvider": "openai",
                    "defaultWire": "openai-chat",
                    "defaults": { "baseUrl": "", "model": "gpt-4o", "hideBaseUrlByDefault": false },
                    "searchAliases": ["compatible", "兼容", "gateway", "中转"],
                    "tags": ["自定义兼容"],
                    "knownLimitations": ["只验证当前请求链路，不保证完整官方能力"],
                }),
                json!({
                    "id": "anthropic-compatible",
                    "brand": "Anthropic Compatible",
                    "title": "Anthropic 兼容",
                    "description": "自定义 Anthropic 兼容地址 · 不保证全部高级能力",
                    "accessCategory": "custom_compatible",
                    "supportTier": "custom",
                    "channelId": "anthropic-compatible",
                    "authMethod": "api_key",
                    "legacyProvider": "anthropic",
                    "defaultWire": "anthropic-messages",
                    "defaults": { "baseUrl": "", "model": "claude-sonnet-4-20250514", "hideBaseUrlByDefault": false },
                    "searchAliases": ["claude compatible", "anthropic 兼容"],
                    "tags": ["自定义兼容"],
                    "knownLimitations": ["只验证当前请求链路，不保证完整官方能力"],
                }),
            ]
        })
        .clone()
}

pub fn resolve_service_template_id(channel_id: &str, auth_method: &str) -> Option<String> {
    if channel_id.trim().is_empty() {
        return None;
    }
    let normalized = normalize_channel_id(channel_id);
    let templates = service_templates_list();
    if let Some(exact) = templates.iter().find(|t| {
        t["channelId"].as_str() == Some(normalized) && t["authMethod"].as_str() == Some(auth_method)
    }) {
        return exact["id"].as_str().map(str::to_owned);
    }
    if let Some(by_ch) = templates
        .iter()
        .find(|t| t["channelId"].as_str() == Some(normalized))
    {
        return by_ch["id"].as_str().map(str::to_owned);
    }
    if normalized == "opencode-go" {
        return Some("opencode-go".to_owned());
    }
    None
}

pub fn validate_custom_headers(headers: &Value) -> Result<(), String> {
    let Some(map) = headers.as_object() else {
        return Ok(());
    };
    let protected = channel_registry()["protectedHeaders"]
        .as_array()
        .expect("protectedHeaders");
    for key in map.keys() {
        let normalized = key.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Err("custom_header_name_empty".to_owned());
        }
        if protected.iter().any(|p| p.as_str() == Some(&normalized)) {
            return Err(format!("custom_header_protected:{normalized}"));
        }
    }
    Ok(())
}

pub fn is_official_openai_api(base_url: &str) -> bool {
    reqwest::Url::parse(base_url.trim())
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.eq_ignore_ascii_case("api.openai.com"))
        })
        .unwrap_or(false)
}

pub fn sort_reasoning_efforts(levels: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for level in levels {
        if !out.contains(level) {
            out.push(level.clone());
        }
    }
    out.sort_by_key(|level| {
        EFFORT_ORDER
            .iter()
            .position(|known| known == &level.as_str())
            .unwrap_or(EFFORT_ORDER.len())
    });
    out
}

pub fn is_model_reasoning_effort(level: &str) -> bool {
    EFFORT_ORDER.contains(&level)
}

pub struct ResolvedChannelView {
    pub channel_id: String,
    pub auth_method: String,
    pub wire: String,
    pub base_url: String,
    pub endpoint: String,
    pub test_endpoint: String,
    pub headers: Map<String, Value>,
    pub descriptor: Value,
    pub legacy_provider: &'static str,
    pub reasoning_param_style: String,
    pub reasoning_effort_map: Option<Value>,
    pub reasoning_effort_levels: Option<Vec<String>>,
    pub reasoning_default_effort: Option<String>,
    pub supports_reasoning: bool,
    pub supports_prompt_caching: bool,
}

fn gemini_model_path(model: &str) -> String {
    let raw = model.trim();
    if raw.is_empty() {
        "models/gemini-2.5-pro".to_owned()
    } else if raw.starts_with("models/") {
        raw.to_owned()
    } else {
        format!("models/{raw}")
    }
}

fn endpoint_for_wire(
    base_url: &str,
    wire: &str,
    model: &str,
    api_key: &str,
    stream: bool,
) -> String {
    let root = base_url.trim_end_matches('/');
    match wire {
        "anthropic-messages" => format!("{root}/v1/messages"),
        "openai-responses" => format!("{root}/responses"),
        "gemini" => {
            let method = if stream {
                "streamGenerateContent?alt=sse"
            } else {
                "generateContent"
            };
            let key_param = if api_key.is_empty() {
                String::new()
            } else {
                let mut u = reqwest::Url::parse("https://unused.invalid").expect("static url");
                u.query_pairs_mut().append_pair("key", api_key);
                let pair = u.query().unwrap_or("");
                let sep = if method.contains('?') { '&' } else { '?' };
                format!("{sep}{pair}")
            };
            format!("{root}/{}:{method}{key_param}", gemini_model_path(model))
        }
        _ => format!("{root}/chat/completions"),
    }
}

fn normalize_reasoning_effort_map(value: Option<&Value>) -> Option<Value> {
    let map = value?.as_object()?;
    let mut normalized = Map::new();
    for (key, raw) in map {
        let name = key.trim();
        if name.is_empty() {
            continue;
        }
        match raw {
            Value::Number(n) if n.as_f64().is_some_and(f64::is_finite) => {
                normalized.insert(name.to_owned(), raw.clone());
            }
            Value::String(s) if !s.trim().is_empty() => {
                normalized.insert(name.to_owned(), Value::String(s.trim().to_owned()));
            }
            _ => {}
        }
    }
    (!normalized.is_empty()).then_some(Value::Object(normalized))
}

fn merge_header_map(dst: &mut Map<String, Value>, src: Option<&Map<String, Value>>) {
    let Some(src) = src else { return };
    for (k, v) in src {
        if v.is_null() {
            continue;
        }
        let s = match v {
            Value::String(s) => s.clone(),
            Value::Number(_) | Value::Bool(_) => v.to_string(),
            _ => continue,
        };
        if s.is_empty() {
            continue;
        }
        dst.insert(k.clone(), Value::String(s));
    }
}

pub fn resolve_channel_view(config: &Value, api_key: &str) -> Result<ResolvedChannelView, String> {
    if let Some(code) = retired_model_config_code(config) {
        return Err(code.to_owned());
    }
    let inferred = infer_channel_id(config);
    let channel_id = normalize_channel_id(&inferred).to_owned();
    let descriptor = get_channel_descriptor(&channel_id)
        .ok_or_else(|| format!("unknown_channel:{channel_id}"))?;
    let is_go = channel_id == "opencode-go";

    let auth_method = config
        .get("authMethod")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("api_key")
        .to_owned();
    let auth_rule = descriptor["authMethods"]
        .get(&auth_method)
        .filter(|v| v.is_object())
        .ok_or_else(|| format!("unsupported_auth_method:{channel_id}:{auth_method}"))?;

    let wire_override = config
        .get("wireOverride")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            config
                .get("wire")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        });
    let default_base = descriptor["defaults"]["baseUrl"].as_str().unwrap_or("");
    let default_model = descriptor["defaults"]["model"].as_str().unwrap_or("");
    let configured_base = match auth_method.as_str() {
        "oauth_chatgpt" => CHATGPT_SUBSCRIPTION_BASE_URL,
        "oauth_grok" => GROK_SUBSCRIPTION_BASE_URL,
        _ => config
            .get("baseUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_base),
    };
    let model_id = config
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_model);

    let wire = if auth_method == "oauth_chatgpt" || auth_method == "oauth_grok" {
        auth_rule["wire"].as_str().unwrap_or("openai-responses")
    } else if is_go && wire_override.is_none() {
        channel::go_wire_for_model(model_id)
    } else if wire_override.is_none()
        && channel_id == "openai"
        && auth_method == "api_key"
        && is_official_openai_api(configured_base)
        && channel::openai_official_requires_responses(model_id)
    {
        "openai-responses"
    } else {
        wire_override
            .or_else(|| auth_rule["wire"].as_str())
            .or_else(|| descriptor["defaultWire"].as_str())
            .unwrap_or("openai-chat")
    };

    let allowed = descriptor["allowedWires"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if let Some(ov) = wire_override
        && (!allowed.iter().any(|w| w.as_str() == Some(ov))
            || (matches!(auth_method.as_str(), "oauth_chatgpt" | "oauth_grok") && ov != wire))
    {
        return Err(format!("unsupported_wire:{channel_id}:{ov}"));
    }
    if !allowed.iter().any(|w| w.as_str() == Some(wire)) {
        return Err(format!("unsupported_wire:{channel_id}:{wire}"));
    }

    let base_url = if is_go {
        let parsed_wire: Wire = serde_json::from_value(json!(wire)).unwrap_or(Wire::Chat);
        channel::go_base_url(parsed_wire, configured_base, default_base)
    } else {
        configured_base.to_owned()
    };

    if let Some(custom) = config.get("customHeaders").filter(|v| !v.is_null()) {
        validate_custom_headers(custom)?;
    }

    let mut headers = Map::new();
    match wire {
        "anthropic-messages" => {
            headers.insert("Content-Type".into(), json!("application/json"));
            if !api_key.is_empty() {
                headers.insert("x-api-key".into(), json!(api_key));
            }
            headers.insert("anthropic-version".into(), json!("2023-06-01"));
        }
        "gemini" => {
            headers.insert("Content-Type".into(), json!("application/json"));
        }
        _ => {
            headers.insert("Content-Type".into(), json!("application/json"));
            if !api_key.is_empty() {
                headers.insert("Authorization".into(), json!(format!("Bearer {api_key}")));
            }
            if wire == "openai-responses" && !is_official_openai_api(&base_url) {
                headers.insert("OpenAI-Beta".into(), json!("responses=experimental"));
            }
            if let Some(account_id) = config
                .get("accountId")
                .or_else(|| config.get("oauthAccountId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                headers.insert("chatgpt-account-id".into(), json!(account_id));
            }
        }
    }
    merge_header_map(&mut headers, descriptor["headers"].as_object());
    if is_go {
        let parsed_wire: Wire = serde_json::from_value(json!(wire)).unwrap_or(Wire::Chat);
        if let Ok(go_headers) = channel::go_headers(parsed_wire, config) {
            merge_header_map(&mut headers, Some(&go_headers));
        }
    }
    merge_header_map(
        &mut headers,
        config.get("customHeaders").and_then(Value::as_object),
    );

    let mut reasoning = if is_go {
        channel::go_reasoning(wire, model_id, config)
            .unwrap_or_else(|_| descriptor["capabilities"]["reasoning"].clone())
    } else {
        descriptor["capabilities"]["reasoning"].clone()
    };

    if !is_go && let Some(val) = config.get("supportsReasoning").filter(|v| !v.is_null()) {
        let supported = val.as_bool().unwrap_or(false);
        reasoning["supported"] = json!(supported);
        if !supported {
            reasoning["paramStyle"] = json!("none");
        }
    }
    if !is_go
        && let Some(style) = config
            .get("reasoningParamStyle")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    {
        reasoning["paramStyle"] = json!(style);
        reasoning["supported"] = json!(style != "none");
    }
    let fixed_reasoning_channel = matches!(
        channel_id.as_str(),
        "opencode-go" | "deepseek" | "kimi-coding-plan" | "moonshot" | "grok"
    );
    if !is_go
        && let Some(effort_map) = normalize_reasoning_effort_map(config.get("reasoningEffortMap"))
    {
        reasoning["effortMap"] = effort_map.clone();
        if !fixed_reasoning_channel && let Some(obj) = effort_map.as_object() {
            let raw_levels: Vec<String> = obj
                .keys()
                .filter(|k| is_model_reasoning_effort(k))
                .cloned()
                .collect();
            let map_levels = sort_reasoning_efforts(&raw_levels);
            if !map_levels.is_empty() {
                reasoning["effortLevels"] = json!(map_levels);
                let current_default = reasoning["defaultEffort"].as_str().unwrap_or("");
                if !map_levels.iter().any(|l| l == current_default) {
                    let chosen = ["default", "medium", "high", "low"]
                        .iter()
                        .find(|cand| map_levels.iter().any(|l| l == *cand))
                        .map(|s| (*s).to_owned())
                        .or_else(|| map_levels.first().cloned());
                    if let Some(def) = chosen {
                        reasoning["defaultEffort"] = json!(def);
                    }
                }
            }
        }
    }

    let supports_prompt_caching = match config.get("supportsPromptCaching").filter(|v| !v.is_null())
    {
        Some(v) => v.as_bool().unwrap_or(false),
        None => descriptor["capabilities"]["promptCache"].as_bool() != Some(false),
    };

    let reasoning_effort_levels = reasoning["effortLevels"].as_array().map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    });
    let reasoning_effort_map = reasoning
        .get("effortMap")
        .filter(|v| v.is_object())
        .cloned();
    let reasoning_default_effort = reasoning["defaultEffort"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let reasoning_param_style = reasoning["paramStyle"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("none")
        .to_owned();
    let supports_reasoning = reasoning["supported"].as_bool().unwrap_or(false);

    let endpoint = endpoint_for_wire(&base_url, wire, model_id, api_key, true);
    let test_endpoint = endpoint_for_wire(&base_url, wire, model_id, api_key, false);

    let wire_owned = wire.to_owned();
    let legacy_provider = legacy_provider_for_wire(wire);
    Ok(ResolvedChannelView {
        channel_id,
        auth_method,
        wire: wire_owned,
        base_url,
        endpoint,
        test_endpoint,
        headers,
        descriptor,
        legacy_provider,
        reasoning_param_style,
        reasoning_effort_map,
        reasoning_effort_levels,
        reasoning_default_effort,
        supports_reasoning,
        supports_prompt_caching,
    })
}

pub struct CatalogRequestConfig {
    pub channel_id: String,
    pub wire: String,
    pub base_url: String,
    pub headers: Map<String, Value>,
    pub model_catalog_override: bool,
}

pub fn resolve_model_catalog_request_config(
    config: &Value,
    api_key: &str,
) -> Result<CatalogRequestConfig, String> {
    let resolved = resolve_channel_view(config, api_key)?;
    if let Some(override_cfg) = resolved
        .descriptor
        .get("modelCatalog")
        .filter(|v| v.is_object())
    {
        let wire = override_cfg["wire"]
            .as_str()
            .unwrap_or(&resolved.wire)
            .to_owned();
        let base_url = override_cfg["baseUrl"]
            .as_str()
            .unwrap_or(&resolved.base_url)
            .to_owned();
        let mut headers = Map::new();
        match wire.as_str() {
            "anthropic-messages" => {
                if !api_key.is_empty() {
                    headers.insert("x-api-key".into(), json!(api_key));
                }
                headers.insert("anthropic-version".into(), json!("2023-06-01"));
            }
            "gemini" => {}
            _ => {
                if !api_key.is_empty() {
                    headers.insert("Authorization".into(), json!(format!("Bearer {api_key}")));
                }
            }
        }
        merge_header_map(
            &mut headers,
            config.get("customHeaders").and_then(Value::as_object),
        );
        return Ok(CatalogRequestConfig {
            channel_id: resolved.channel_id,
            wire,
            base_url,
            headers,
            model_catalog_override: true,
        });
    }
    Ok(CatalogRequestConfig {
        channel_id: resolved.channel_id,
        wire: resolved.wire,
        base_url: resolved.base_url,
        headers: resolved.headers,
        model_catalog_override: false,
    })
}
