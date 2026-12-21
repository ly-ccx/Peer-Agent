//! Non-mock end-to-end real `peer-native core --stdio` RPC schema parity test.
//!
//! Seeds an isolated `TempDir` `PEER_AGENT_HOME` (never touching host `~/.peer-agent`)
//! with realistic `v0.1.0` legacy multi-channel `llm-providers.json` (UUID-keyed models
//! across DeepSeek, GLM Coding Plan ×2, OpenCode Go ×3, Google Gemini, OpenAI ×2),
//! `settings.json`, real Bots with cat avatar parts, historical conversation JSONL,
//! group chat, and channel budget — then connects the REAL compiled `peer-native`
//! daemon through production `PeerRpcClient` + `hydrate_wave4_domains_rpc` + Headless UI.

#![forbid(unsafe_code)]

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use nsh_core::{
    geometry::{Size, px},
    platform::Os,
    prelude::*,
};
use peer_core_rpc::{LocalCoreClientConfig, TransportMode};
use peer_desktop_nsh::{
    rpc::{
        BotAvatarModel, ConversationRole, CreateGroupChatRequest, PeerRpcClient,
        ReadConversationRequest, RuntimeBinding, SetConversationRuntimeRequest,
        SettingsAppearanceMode, SettingsSection, UpdateChannelPreference,
        build_nsh_reverse_host_handler, decode_read_conversation, looks_like_uuid,
    },
    state::{CapturePopoverMode, RuntimeBridge, RuntimeSnapshot, ShellViewMode},
    state_wave4::hydrate_wave4_domains_rpc,
    ui::{
        composer::runtime_capsule::{resolve_capsule_summary, unique_effort_segments},
        i18n::{Locale, UiStrings},
        shell::{ShellProps, peer_shell},
        theme::FrostTheme,
    },
};
use serde_json::json;
use tempfile::TempDir;

const DEEPSEEK_UUID: &str = "7dae505d-d00a-4dc7-8c06-0f06b06d7537";
const GLM_5_UUID: &str = "e21a79b2-2bc4-46e4-800e-70423a8c9011";
const GLM_47_UUID: &str = "e21a79b2-2bc4-46e4-800e-70423a8c9012";
const OPENCODE_1_UUID: &str = "6bfd6ecd-43f4-420d-ab2f-df4b4d110001";
const OPENCODE_2_UUID: &str = "6bfd6ecd-43f4-420d-ab2f-df4b4d110002";
const OPENCODE_3_UUID: &str = "6bfd6ecd-43f4-420d-ab2f-df4b4d110003";
const GEMINI_UUID: &str = "a1b2c3d4-1111-4222-8333-444455556666";
const OPENAI_1_UUID: &str = "b2c3d4e5-2222-4333-8444-555566667777";
const OPENAI_2_UUID: &str = "b2c3d4e5-2222-4333-8444-555566667778";

fn locate_peer_native_binary() -> Option<PathBuf> {
    std::env::var_os("PEER_CORE_BINARY_PATH")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?.parent()?;
            let bin_name = if cfg!(windows) {
                "peer-native.exe"
            } else {
                "peer-native"
            };
            let debug_bin = repo_root.join("target/debug").join(bin_name);
            if debug_bin.is_file() {
                return Some(debug_bin);
            }
            let release_bin = repo_root.join("target/release").join(bin_name);
            release_bin.is_file().then_some(release_bin)
        })
}

fn seed_realistic_v010_legacy_home(data_home: &Path) {
    // 1. Realistic v0.1.0 v2 `llm-providers.json` matching owner's real multi-channel layout:
    //    5 distinct channels (DeepSeek ×1, GLM Coding Plan ×2, OpenCode Go ×3, Google Gemini ×1, OpenAI ×2)
    //    = 9 UUID-keyed model entries, including colliding reasoning effort aliases on OpenAI.
    let providers_v2 = json!({
        "version": 2,
        "channels": [
            {
                "id": "grp-deepseek",
                "groupId": "grp-deepseek",
                "name": "DeepSeek",
                "channelId": "deepseek",
                "provider": "openai_compatible",
                "authMethod": "api_key",
                "baseUrl": "https://api.deepseek.com/v1",
                "apiKeyConfigured": true,
                "apiKeyMasked": "sk-ds-••••••••8a1f",
                "currency": "CNY",
                "createdAt": "2026-11-10T08:00:00.000Z"
            },
            {
                "id": "grp-glm-cn",
                "groupId": "grp-glm-cn",
                "name": "GLM Coding Plan (国区)",
                "channelId": "glm-coding-plan",
                "provider": "openai_compatible",
                "authMethod": "api_key",
                "baseUrl": "https://open.bigmodel.cn/api/coding/paas/v4",
                "apiKeyConfigured": true,
                "apiKeyMasked": "sk-glm-••••••••9021",
                "currency": "CNY",
                "createdAt": "2026-11-11T08:00:00.000Z"
            },
            {
                "id": "grp-opencode-go",
                "groupId": "grp-opencode-go",
                "name": "OpenCode Go",
                "channelId": "opencode-go",
                "serviceTemplateId": "opencode-go",
                "provider": "openai_compatible",
                "authMethod": "api_key",
                "baseUrl": "https://opencode.ai/zen/go/v1",
                "apiKeyConfigured": true,
                "apiKeyMasked": "sk-oc-••••••••4f2a",
                "currency": "USD",
                "createdAt": "2026-11-12T08:00:00.000Z"
            },
            {
                "id": "grp-google",
                "groupId": "grp-google",
                "name": "Google Gemini",
                "channelId": "google",
                "provider": "google",
                "authMethod": "api_key",
                "baseUrl": "https://generativelanguage.googleapis.com/v1beta",
                "apiKeyConfigured": true,
                "apiKeyMasked": "AIza••••••••3e9b",
                "currency": "USD",
                "createdAt": "2026-11-13T08:00:00.000Z"
            },
            {
                "id": "grp-openai",
                "groupId": "grp-openai",
                "name": "OpenAI",
                "channelId": "openai",
                "provider": "openai",
                "authMethod": "api_key",
                "baseUrl": "https://api.openai.com/v1",
                "apiKeyConfigured": true,
                "apiKeyMasked": "sk-proj-••••••••7c0d",
                "currency": "USD",
                "createdAt": "2026-11-14T08:00:00.000Z"
            }
        ],
        "models": [
            {
                "id": DEEPSEEK_UUID,
                "groupId": "grp-deepseek",
                "model": "deepseek-chat",
                "modelLabel": "deepseek-chat",
                "enabled": true,
                "isDefault": true,
                "contextWindow": 131072,
                "supportsReasoning": true,
                "reasoningEffortLevels": ["off", "high"],
                "reasoningDefaultEffort": "high",
                "createdAt": "2026-11-10T08:01:00.000Z"
            },
            {
                "id": GLM_5_UUID,
                "groupId": "grp-glm-cn",
                "model": "glm-5",
                "modelLabel": "GLM-5",
                "enabled": true,
                "isDefault": false,
                "contextWindow": 128000,
                "supportsReasoning": true,
                "reasoningEffortLevels": ["off", "medium", "high"],
                "reasoningDefaultEffort": "medium",
                "createdAt": "2026-11-11T08:01:00.000Z"
            },
            {
                "id": GLM_47_UUID,
                "groupId": "grp-glm-cn",
                "model": "glm-4.7-plus",
                "modelLabel": "GLM-4.7 Plus",
                "enabled": true,
                "isDefault": false,
                "contextWindow": 128000,
                "supportsVision": true,
                "createdAt": "2026-11-11T08:02:00.000Z"
            },
            {
                "id": OPENCODE_1_UUID,
                "groupId": "grp-opencode-go",
                "model": "glm-5",
                "modelLabel": "glm-5",
                "enabled": true,
                "isDefault": false,
                "contextWindow": 128000,
                "createdAt": "2026-11-12T08:01:00.000Z"
            },
            {
                "id": OPENCODE_2_UUID,
                "groupId": "grp-opencode-go",
                "model": "kimi-k2.5",
                "modelLabel": "kimi-k2.5",
                "enabled": true,
                "isDefault": false,
                "contextWindow": 256000,
                "supportsReasoning": true,
                "reasoningEffortLevels": ["low", "medium", "high"],
                "createdAt": "2026-11-12T08:02:00.000Z"
            },
            {
                "id": OPENCODE_3_UUID,
                "groupId": "grp-opencode-go",
                "model": "minimax-m2.5",
                "modelLabel": "minimax-m2.5",
                "enabled": true,
                "isDefault": false,
                "contextWindow": 128000,
                "createdAt": "2026-11-12T08:03:00.000Z"
            },
            {
                "id": GEMINI_UUID,
                "groupId": "grp-google",
                "model": "gemini-2.5-pro",
                "modelLabel": "Gemini 2.5 Pro",
                "enabled": true,
                "isDefault": false,
                "contextWindow": 1000000,
                "supportsVision": true,
                "supportsReasoning": true,
                "reasoningEffortLevels": ["none", "low", "medium", "high"],
                "createdAt": "2026-11-13T08:01:00.000Z"
            },
            {
                "id": OPENAI_1_UUID,
                "groupId": "grp-openai",
                "model": "gpt-5.4",
                "modelLabel": "GPT-5.4",
                "enabled": true,
                "isDefault": false,
                "contextWindow": 400000,
                "supportsVision": true,
                "supportsReasoning": true,
                "reasoningEffortLevels": ["off", "none", "minimal", "low", "medium", "default", "high", "xhigh", "max"],
                "reasoningDefaultEffort": "high",
                "createdAt": "2026-11-14T08:01:00.000Z"
            },
            {
                "id": OPENAI_2_UUID,
                "groupId": "grp-openai",
                "model": "gpt-5.4-mini",
                "modelLabel": "GPT-5.4 Mini",
                "enabled": true,
                "isDefault": false,
                "contextWindow": 400000,
                "supportsReasoning": true,
                "reasoningEffortLevels": ["low", "medium", "high"],
                "createdAt": "2026-11-14T08:02:00.000Z"
            }
        ]
    });
    fs::write(
        data_home.join("llm-providers.json"),
        serde_json::to_vec_pretty(&providers_v2).expect("serialize llm-providers.json"),
    )
    .expect("write llm-providers.json");

    // 2. Realistic `settings.json`
    let settings = json!({
        "locale": "zh-CN",
        "replyLanguage": "zh-CN",
        "appearance": { "mode": "light", "density":"compact" },
        "updateChannel": "beta"
    });
    fs::write(
        data_home.join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("serialize settings.json"),
    )
    .expect("write settings.json");
}

fn seed_global_history(tmp: &TempDir) {
    use peer_store::matter::{MatterStore, v10::cutover::OfflineIsolation};
    let home = tmp.path().canonicalize().unwrap();
    let global = peer_project_agent::NativeProjectHost::new(&home, "test", None)
        .unwrap()
        .ensure_global_bot()
        .unwrap();
    let id = global.profile.agent_conversation_id.unwrap();
    // Keep the generated registration but stage a pre-cutover database in this fresh TempDir.
    fs::rename(
        home.join("project-runtime/matters.sqlite"),
        home.join("empty-v10.sqlite"),
    )
    .unwrap();
    peer_store::ConversationStore::new(&home)
        .create_project_conversation(
            &peer_store::NewProjectConversation {
                id: Some(&id),
                title: "Peer",
                workspace_id: &global.workspace_id,
                workspace_path: home.join("global-workspace").to_str(),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: "2026-12-20T08:59:00.000Z",
            },
            None,
            None,
        )
        .unwrap();
    let legacy_history = format!(
        "{}\n{}\n{}\n",
        json!({
            "id": "hist-u-1",
            "role": "user",
            "kind": "user_input",
            "content": "请检查真实模型提供商与思考力度配置",
            "createdAt": "2026-12-20T09:00:00.000Z"
        }),
        json!({
            "id": "hist-a-1",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "已完成核查：5 个渠道与 9 个模型全部正常解析，零 UUID 泄露。",
            "createdAt": "2026-12-20T09:00:12.000Z"
        }),
        json!({"id":"hist-failure","role":"assistant","kind":"system_card","card":"agent_unavailable","content":"","cards":[{"kind":"agent_unavailable","errorCode":"agent_unavailable"}],"createdAt":"2026-12-20T09:00:13.000Z"})
    );

    fs::write(
        home.join("conversations").join(format!("{id}.jsonl")),
        legacy_history,
    )
    .unwrap();
    MatterStore::new(&home).create_legacy_fixture().unwrap();
    let guard = OfflineIsolation::acquire(&home, true, true, true).unwrap();
    peer_project_agent::vnext::offline::migrate(&guard).unwrap();
}

fn desktop_config(root: nsh_core::element::Root) -> nsh_engine::EngineConfig {
    let mut config = nsh_engine::EngineConfig::new(root);
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(px(1280.0), px(860.0));
    config
}

fn contains_any_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 36 {
        return false;
    }
    for i in 0..=(bytes.len() - 36) {
        if let Ok(slice) = std::str::from_utf8(&bytes[i..i + 36])
            && looks_like_uuid(slice)
        {
            return true;
        }
    }
    false
}

#[tokio::test]
async fn real_peer_native_v010_legacy_dirty_data_full_rpc_and_ui_parity() {
    let Some(binary_path) = locate_peer_native_binary() else {
        eprintln!(
            "skipping real_core_rpc_parity: peer-native binary not found in target/debug or target/release"
        );
        return;
    };

    let tmp = TempDir::new().expect("isolated PEER_AGENT_HOME");
    let data_home = tmp.path();
    seed_realistic_v010_legacy_home(data_home);
    seed_global_history(&tmp);

    let cfg = LocalCoreClientConfig::new(data_home)
        .with_transport(TransportMode::Stdio)
        .with_binary_path(binary_path)
        .with_client_info("peer-desktop", env!("CARGO_PKG_VERSION"))
        .with_heartbeat_interval(None)
        .with_reverse_host(build_nsh_reverse_host_handler(|_| Ok(()), |_| {}));

    let rpc = PeerRpcClient::connect(cfg.clone())
        .await
        .expect("connect real peer-native core --stdio");

    let clean_list = rpc.runtime_instances_list().await.unwrap();
    let manifests = rpc.runtime_manifests_list().await.unwrap();
    assert!(manifests["manifests"].as_array().unwrap().len() >= 12);
    for (rev, id, manifest, name) in [
        (0, "codex-work", "codex", "Codex CLI"),
        (1, "open-work", "opencode", "OpenCode"),
    ] {
        let receipt=rpc.runtime_upsert(rev,json!({"instanceId":id,"manifestId":manifest,"displayName":name,"enabled":false,"authMode":"byos"})).await.unwrap();
        assert_eq!(receipt["revision"], rev + 1);
    }
    assert_eq!(clean_list["defaultInstanceId"], "peer-builtin");
    assert!(rpc.runtime_delete(0, "open-work").await.is_err());
    let stats = rpc.usage_stats().await.unwrap();
    fs::create_dir_all(data_home.join("usage")).unwrap();
    fs::write(data_home.join("usage/requests.jsonl"),format!("{}\n",json!({"at":stats["generatedAt"],"model":"deepseek-chat","providerId":DEEPSEEK_UUID,"inputTokens":12345,"outputTokens":456,"estimatedCostUsd":1.25}))).unwrap();
    // Seed real Bots, cat avatar parts, group chat, and channel budget via real Core RPCs!
    let _ = rpc.ensure_global_bot().await.expect("ensure global bot");
    let created_bot = rpc
        .create_managed_bot("Rust 架构猫")
        .await
        .expect("create managed bot");
    assert!(created_bot.ok);
    let ws_id = created_bot.workspace_id.clone();

    let prof_res = rpc
        .update_bot_profile(json!({
            "workspaceId": ws_id,
            "displayName": "Rust 架构猫",
            "avatarParts": {
                "shape": "star",
                "color": "#6474e5",
                "head": "crown",
                "neck": "moon",
                "backdrop": true
            }
        }))
        .await
        .expect("update bot profile with real avatarParts schema");
    assert_eq!(
        prof_res["ok"], true,
        "avatarParts update must succeed on real core: {prof_res}"
    );

    // Save real ADR 142 channel budget on GLM Coding Plan (`grp-glm-cn`) using exact real schema
    let budget_get = rpc
        .usage_channel_budget("grp-glm-cn")
        .await
        .expect("read channel budget");
    let rev = budget_get["revision"].as_str().unwrap_or("");
    let budget_save = rpc
        .usage_save_channel_budget(
            "grp-glm-cn",
            rev,
            json!({
                "enabled": true,
                "monthlyLimitUsd": "42.00"
            }),
        )
        .await
        .expect("save channel budget");
    assert!(
        budget_save
            .get("revision")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty()),
        "channel budget save must return updated revision: {budget_save}"
    );

    // Create a second managed bot so multi-Bot roster & avatar restoration are verified.
    let created_bot2 = rpc
        .create_managed_bot("前端视觉猫")
        .await
        .expect("create second managed bot");
    assert!(created_bot2.ok);

    // Note: `group.chat.create` requires Daemon mode; on `--stdio` verify `group.chat.list`
    // succeeds cleanly without schema decode errors.
    let grp_list = rpc.list_groups().await.expect("list group chats on stdio");
    assert!(grp_list.ok, "group.chat.list must succeed");
    let _ = CreateGroupChatRequest {
        operation_id: "parity-grp-1".to_owned(),
        title: "发版验收联调群".to_owned(),
        description: Some("真数据端到端协议核验".to_owned()),
        member_bot_ids: vec!["__global__".to_owned(), ws_id.clone()],
        coordinator_bot_id: Some("__global__".to_owned()),
    };

    // Verify sanitized RuntimeBinding passes real `project.conversation.setRuntime` validation!
    // Peer Core `resolve_harness_model` expects canonical `<providerId>::<modelId>` (e.g.
    // `grp-openai::gpt-5.4` or `grp-opencode-go::glm-5`), NOT bare UUIDs.
    let set_rt_res = rpc
        .set_conversation_runtime(&SetConversationRuntimeRequest {
            workspace_id: ws_id.clone(),
            conversation_id: None,
            runtime_binding: RuntimeBinding {
                kind: "peer".to_owned(),
                instance_id: Some("local:peer".to_owned()), // must be sanitized away!
                model: Some("grp-openai::gpt-5.4".to_owned()),
                effort: Some("high".to_owned()),
                acp_product_id: Some("ignored-non-acp".to_owned()), // must be sanitized away!
            }
            .sanitized_for_rpc(),
        })
        .await
        .expect("set_conversation_runtime with sanitized RuntimeBinding");
    assert_eq!(
        set_rt_res.get("ok").and_then(|v| v.as_bool()),
        Some(true),
        "sanitized canonical Peer RuntimeBinding must pass real peer-core validation: {set_rt_res}"
    );
    // Also verify disambiguation when two channels (`grp-glm-cn` & `grp-opencode-go`) share `glm-5`:
    let set_glm_res = rpc
        .set_conversation_runtime(&SetConversationRuntimeRequest {
            workspace_id: ws_id.clone(),
            conversation_id: None,
            runtime_binding: RuntimeBinding {
                kind: "peer".to_owned(),
                instance_id: None,
                model: Some("grp-opencode-go::glm-5".to_owned()),
                effort: None,
                acp_product_id: None,
            }
            .sanitized_for_rpc(),
        })
        .await
        .expect("set_conversation_runtime with disambiguated glm-5");
    assert_eq!(
        set_glm_res.get("ok").and_then(|v| v.as_bool()),
        Some(true),
        "disambiguated grp-opencode-go::glm-5 must pass real peer-core validation: {set_glm_res}"
    );
    // Switch back to grp-openai::gpt-5.4 (high effort) for UI assertion below.
    let _ = rpc
        .set_conversation_runtime(&SetConversationRuntimeRequest {
            workspace_id: ws_id.clone(),
            conversation_id: None,
            runtime_binding: RuntimeBinding {
                kind: "peer".to_owned(),
                instance_id: None,
                model: Some("grp-openai::gpt-5.4".to_owned()),
                effort: Some("high".to_owned()),
                acp_product_id: None,
            }
            .sanitized_for_rpc(),
        })
        .await
        .expect("restore gpt-5.4 binding");

    let bootstrap_snap = rpc.bootstrap().await.expect("bootstrap real peer-native");
    let bot_item = bootstrap_snap
        .bots
        .iter()
        .find(|b| b.workspace_id == ws_id)
        .expect("created bot present in bootstrap");
    let conv_id = bot_item.effective_conversation_id();
    let global = bootstrap_snap.bots.iter().find(|b| b.is_global()).unwrap();
    let record: serde_json::Value = serde_json::from_slice(
        &fs::read(data_home.join("projects/global-bot-bootstrap.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(global.workspace_id, record["workspaceId"]);
    let page = rpc
        .read_conversation(&ReadConversationRequest {
            workspace_id: global.workspace_id.clone(),
            conversation_id: None,
            before: None,
            limit: Some(50),
            view: Some("interactions".into()),
            include_quiet_feed: Some(true),
            source_version: None,
            delta_cursor: None,
        })
        .await
        .unwrap();
    assert!(page.ok);
    assert_eq!(
        page.logical_conversation_id.as_deref(),
        Some(global.logical_conversation_id.as_str())
    );
    assert!(
        page.messages
            .iter()
            .any(|m| m.role == ConversationRole::Assistant && m.content.contains("已完成核查"))
    );
    assert_eq!(global.preview, "Agent unavailable");
    assert_eq!(
        peer_desktop_nsh::ui::roster::bot_preview(
            global,
            UiStrings::for_locale(Locale::from_code("zh-CN"))
        ),
        "助手暂不可用"
    );
    assert!(
        chrono::DateTime::parse_from_rfc3339(global.last_active_at.as_deref().unwrap()).is_ok()
    );
    assert!(
        page.messages
            .iter()
            .any(|m| m.content.contains("请检查真实"))
    );

    // Hydrate production `RuntimeBridge` using REAL `rpc.bootstrap()`, `rpc.load_runtime_catalog()`,
    // and `hydrate_wave4_domains_rpc`!
    let bridge = RuntimeBridge::global();
    let catalog = rpc
        .load_runtime_catalog()
        .await
        .expect("load real runtime catalog");
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.ready = true;
        s.server_version = bootstrap_snap.server_version.clone();
        s.daemon_pid = bootstrap_snap.daemon_pid;
        s.locale = bootstrap_snap.settings.effective_locale().to_owned();
        peer_desktop_nsh::rpc::apply_settings_json(
            &mut s.settings_state,
            bootstrap_snap.settings.raw_json.as_ref(),
            None,
        );
        s.bots = bootstrap_snap.bots.clone();
        s.groups = bootstrap_snap.groups.clone();
        s.runtime_catalog = catalog;
    });
    hydrate_wave4_domains_rpc(&rpc, &bridge).await;

    let read_conv = rpc
        .read_conversation(&ReadConversationRequest {
            workspace_id: ws_id.clone(),
            conversation_id: Some(conv_id.clone()),
            before: None,
            limit: Some(50),
            view: Some("interactions".to_owned()),
            include_quiet_feed: Some(true),
            source_version: None,
            delta_cursor: None,
        })
        .await
        .expect("readConversation on real core");
    assert!(read_conv.ok, "readConversation must succeed");
    assert_eq!(
        read_conv.active_runtime.as_ref().map(|r| r.kind.as_str()),
        Some("peer"),
        "readConversation must return real persisted threadRuntime"
    );
    assert_eq!(
        read_conv
            .active_runtime
            .as_ref()
            .and_then(|r| r.model.as_deref()),
        Some("grp-openai::gpt-5.4"),
        "readConversation threadRuntime must preserve canonical Peer model binding"
    );
    // Also verify real `interactions` message envelope decoding (user_input, empty agent_turn skip,
    // agent_reply, context_boundary, nextCursor + hasMore).
    let decoded_hist = decode_read_conversation(&json!({
        "ok": true,
        "logicalConversationId": conv_id,
        "nextCursor": "cur-older-1",
        "hasMore": true,
        "messages": [
            {
                "id": "hist-u-1",
                "role": "user",
                "kind": "user_input",
                "content": "请检查真实模型提供商与思考力度配置",
                "createdAt": "2026-12-20T09:00:00.000Z"
            },
            {
                "id": "hist-turn-empty",
                "role": "assistant",
                "kind": "agent_turn",
                "content": ""
            },
            {
                "id": "hist-a-1",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "已完成核查：5 个渠道与 9 个模型全部正常解析，零 UUID 泄露。",
                "createdAt": "2026-12-20T09:00:12.000Z"
            },
            {
                "id": "hist-ctx-1",
                "kind": "context_boundary",
                "content": "已切换执行模型"
            }
        ]
    }));
    assert!(decoded_hist.has_older);
    assert_eq!(decoded_hist.next_before.as_deref(), Some("cur-older-1"));
    assert_eq!(
        decoded_hist.messages.len(),
        3,
        "empty agent_turn wrapper must be skipped"
    );
    assert_eq!(decoded_hist.messages[0].role, ConversationRole::User);
    assert_eq!(decoded_hist.messages[1].role, ConversationRole::Assistant);
    assert_eq!(decoded_hist.messages[2].role, ConversationRole::System);

    let snap: RuntimeSnapshot = bridge.snapshot();

    assert_eq!(
        snap.runtime_directory.entries[0].instance_id,
        "peer-builtin"
    );
    assert!(
        snap.runtime_directory
            .entries
            .iter()
            .any(|e| e.instance_id == "codex-work" && e.kind == "codex")
    );
    assert!(
        snap.runtime_directory
            .entries
            .iter()
            .any(|e| e.instance_id == "open-work" && e.kind == "acp")
    );
    assert_eq!(snap.usage_state.total_tokens, 12801);
    assert_eq!(snap.usage_state.total_cost_usd_cents, 125);
    assert!(!snap.security_state.sandbox_hooks.is_empty());
    assert!(
        snap.model_routing
            .roles
            .iter()
            .any(|r| r.role_id == "project_agent")
    );
    assert!(snap.remote_access.unavailable);
    // ── HARD ASSERTION 1: Grouped Providers Parity (ZERO duplicate cards, ZERO `0 模型`, ZERO OAuth on api_key) ──
    assert_eq!(
        snap.providers.len(),
        5,
        "expected exactly 5 grouped channels (DeepSeek, GLM, OpenCode Go, Google Gemini, OpenAI), got: {:?}",
        snap.providers
            .iter()
            .map(|p| (&p.group_id, &p.name, p.model_count))
            .collect::<Vec<_>>()
    );
    let opencode = snap
        .providers
        .iter()
        .find(|p| p.group_id == "grp-opencode-go")
        .expect("OpenCode Go grouped channel");
    assert_eq!(opencode.model_count, 3, "OpenCode Go must show 3 models");
    assert!(
        !opencode.supports_oauth,
        "pure api_key OpenCode Go must NEVER show OAuth section"
    );
    assert!(
        opencode.api_key_configured,
        "OpenCode Go apiKeyConfigured must be true"
    );

    let glm = snap
        .providers
        .iter()
        .find(|p| p.group_id == "grp-glm-cn")
        .expect("GLM Coding Plan grouped channel");
    assert_eq!(glm.model_count, 2, "GLM Coding Plan must show 2 models");
    assert!(
        !glm.supports_oauth,
        "pure api_key GLM Coding Plan must NEVER show OAuth section"
    );
    assert_eq!(
        glm.monthly_budget_limit.as_deref(),
        Some("42"),
        "GLM Coding Plan monthly budget must hydrate from classic.usage.channelBudget"
    );

    let openai = snap
        .providers
        .iter()
        .find(|p| p.group_id == "grp-openai")
        .expect("OpenAI grouped channel");
    assert_eq!(openai.model_count, 2, "OpenAI must show 2 models");
    assert!(!openai.supports_oauth);

    for prov in &snap.providers {
        assert!(
            prov.model_count > 0,
            "configured channel '{}' must NEVER display 0 models",
            prov.name
        );
    }

    // ── HARD ASSERTION 2: ZERO raw UUIDs in Peer Core / Composer model labels ──
    let peer_engine = snap
        .runtime_catalog
        .engines
        .iter()
        .find(|e| e.kind.eq_ignore_ascii_case("peer"))
        .expect("Peer Core engine present in dynamic runtime catalog");
    assert_eq!(
        peer_engine.models.len(),
        9,
        "Peer Core catalog must expose all 9 configured models, got: {:?}",
        peer_engine
            .models
            .iter()
            .map(|m| (&m.id, &m.label))
            .collect::<Vec<_>>()
    );
    for engine in &snap.runtime_catalog.engines {
        for model in &engine.models {
            assert!(
                !contains_any_uuid(&model.label),
                "model label MUST NEVER expose raw UUID: engine={} id={} label={}",
                engine.kind,
                model.id,
                model.label
            );
        }
    }

    // Check capsule summary for a binding holding a raw UUID (`OPENAI_1_UUID` & `DEEPSEEK_UUID`)
    let strings_zh = UiStrings::for_locale(Locale::ZhCn);
    let strings_en = UiStrings::for_locale(Locale::En);
    for (uuid, expected_substring) in [(DEEPSEEK_UUID, "deepseek-chat"), (OPENAI_1_UUID, "GPT-5.4")]
    {
        let binding = RuntimeBinding {
            kind: "peer".to_owned(),
            model: Some(uuid.to_owned()),
            effort: Some("high".to_owned()),
            ..Default::default()
        };
        let (_, _, pill_label, effort_label) =
            resolve_capsule_summary(&snap.runtime_catalog, Some(&binding), strings_zh);
        assert!(
            !contains_any_uuid(&pill_label),
            "Composer capsule pill leaked UUID: {pill_label}"
        );
        assert!(
            pill_label.contains(expected_substring),
            "expected capsule pill to show human model name '{expected_substring}', got '{pill_label}'"
        );
        assert_eq!(effort_label, "高");
    }

    // ── HARD ASSERTION 3: ZERO duplicate reasoning effort labels across ALL engines & models ──
    for engine in &snap.runtime_catalog.engines {
        for model in &engine.models {
            let effs = engine.efforts_for_model(Some(&model.id));
            for strings in [strings_zh, strings_en] {
                let segs = unique_effort_segments(&effs, strings);
                let labels: Vec<&str> = segs.iter().map(|(_, l)| l.as_str()).collect();
                let uniq: HashSet<&str> = labels.iter().copied().collect();
                assert_eq!(
                    labels.len(),
                    uniq.len(),
                    "duplicate reasoning effort labels for {}/{}: {labels:?}",
                    engine.kind,
                    model.label
                );
            }
        }
    }
    // Specifically verify OpenAI GPT-5.4 (seeded with all 9 colliding effort aliases) renders exact canonical order!
    let gpt54_effs = peer_engine.efforts_for_model(Some(OPENAI_1_UUID));
    let gpt54_zh_labels: Vec<String> = unique_effort_segments(&gpt54_effs, strings_zh)
        .into_iter()
        .map(|(_, l)| l)
        .collect();
    assert_eq!(
        gpt54_zh_labels,
        vec!["自动", "关闭", "低", "中", "高", "极高"],
        "GPT-5.4 efforts must be deduplicated & canonically ordered"
    );

    // ── HARD ASSERTION 4: Bots, Cat Avatar, Groups, Settings, Security, Remote Access hydrated ──
    let restored_bot = snap
        .bots
        .iter()
        .find(|b| b.workspace_id == ws_id)
        .expect("restored bot present");
    assert_eq!(restored_bot.display_name(), "Rust 架构猫");
    match &restored_bot.profile.avatar {
        Some(BotAvatarModel::Generated {
            shape,
            color,
            head,
            neck,
            ..
        }) => {
            assert_eq!(shape, "star");
            assert_eq!(color, "#6474e5");
            assert_eq!(head.as_deref(), Some("crown"));
            assert_eq!(neck.as_deref(), Some("moon"));
        }
        other => panic!("expected generated cat avatar parts, got {other:?}"),
    }
    assert!(
        snap.bots.iter().any(|b| b.display_name() == "前端视觉猫"),
        "second managed bot must hydrate cleanly"
    );
    assert_eq!(snap.settings_state.locale, "zh-CN");
    assert_eq!(
        snap.settings_state.appearance_mode,
        SettingsAppearanceMode::Light
    );
    assert_eq!(
        snap.settings_state.update_channel,
        UpdateChannelPreference::Beta
    );
    assert!(!snap.security_state.sandbox_backend.is_empty());
    assert!(!snap.remote_access.enabled);

    // ── HARD ASSERTION 5: Headless UI render checks on the REAL hydrated RuntimeSnapshot ──
    let providers_snap = snap.clone();
    std::thread::spawn(move || {
        static SNAP_SLOT: std::sync::OnceLock<std::sync::Mutex<Option<RuntimeSnapshot>>> =
            std::sync::OnceLock::new();
        let slot = SNAP_SLOT.get_or_init(|| std::sync::Mutex::new(None));
        *slot.lock().expect("lock") = Some(providers_snap);

        #[component]
        fn RealProvidersRoot() -> impl IntoElement {
            let s = SNAP_SLOT
                .get()
                .expect("slot")
                .lock()
                .expect("lock")
                .clone()
                .expect("snap");
            peer_shell(ShellProps {
                initial_theme: FrostTheme::Paper,
                initial_snapshot: Some(s),
                initial_view_mode: ShellViewMode::SettingsCenter,
                initial_settings_section: SettingsSection::Providers,
                subscribe_bridge: false,
                ..ShellProps::default()
            })
        }

        let root = nsh_testing::windowed_root::<RealProvidersRoot>();
        let mut app =
            nsh_testing::Headless::start(desktop_config(root)).expect("start Headless providers");
        app.first_render().expect("first render providers");
        app.wait_for("已接入提供商（5）")
            .expect("grouped count 5 rendered");
        app.wait_for("OpenCode Go").expect("OpenCode Go rendered");
        app.wait_for("API 密钥 · 3 个模型")
            .expect("OpenCode Go 3 models rendered");
        app.wait_for("API 密钥 · 2 个模型")
            .expect("GLM/OpenAI 2 models rendered");
        app.wait_for("引擎与模型分工")
            .expect("v0.1.0 aligned nav label rendered");

        // Forbidden leaks must NEVER appear on screen!
        for forbidden in [
            "openai_compatible",
            "api_key",
            "oauth.prompt",
            "usage.channelBudget",
            "pkce",
            "0 模型",
            "订阅授权登录",
        ] {
            assert!(
                !app.shows(forbidden),
                "Settings -> Model Providers leaked forbidden internal text '{forbidden}'"
            );
        }

        // Click GLM Coding Plan and confirm its real budget & models show up cleanly!
        app.press("GLM Coding Plan (国区)").expect("select GLM");
        app.wait_for("GLM-5").expect("GLM-5 model row rendered");
        app.wait_for("GLM-4.7 Plus")
            .expect("GLM-4.7 Plus model row rendered");
        app.wait_for("42")
            .expect("persisted channel budget rendered");
    })
    .join()
    .expect("Headless Providers parity thread panicked");

    // Also render Main Shell with Composer 3-in-1 popover open on the REAL hydrated RuntimeSnapshot!
    let composer_snap = snap.clone();
    std::thread::spawn(move || {
        static COMP_SLOT: std::sync::OnceLock<std::sync::Mutex<Option<RuntimeSnapshot>>> =
            std::sync::OnceLock::new();
        let slot = COMP_SLOT.get_or_init(|| std::sync::Mutex::new(None));
        *slot.lock().expect("lock") = Some(composer_snap);

        #[component]
        fn RealComposerRoot() -> impl IntoElement {
            let s = COMP_SLOT
                .get()
                .expect("slot")
                .lock()
                .expect("lock")
                .clone()
                .expect("snap");
            peer_shell(ShellProps {
                initial_theme: FrostTheme::Paper,
                initial_snapshot: Some(s),
                initial_view_mode: ShellViewMode::Main,
                initial_capture_popover: CapturePopoverMode::RuntimeCapsule,
                subscribe_bridge: false,
                ..ShellProps::default()
            })
        }

        let root = nsh_testing::windowed_root::<RealComposerRoot>();
        let mut app =
            nsh_testing::Headless::start(desktop_config(root)).expect("start Headless composer");
        app.first_render().expect("first render composer");
        app.wait_for("deepseek-chat")
            .expect("human model label deepseek-chat rendered");
        app.wait_for("GPT-5.4")
            .expect("human model label GPT-5.4 rendered");
        app.wait_for("kimi-k2.5")
            .expect("human model label kimi-k2.5 rendered");

        // ZERO raw UUIDs allowed anywhere on screen!
        for uuid in [
            DEEPSEEK_UUID,
            GLM_5_UUID,
            GLM_47_UUID,
            OPENCODE_1_UUID,
            OPENCODE_2_UUID,
            OPENCODE_3_UUID,
            GEMINI_UUID,
            OPENAI_1_UUID,
            OPENAI_2_UUID,
        ] {
            assert!(
                !app.shows(uuid),
                "Composer leaked raw config UUID '{uuid}' onto the screen!"
            );
        }
    })
    .join()
    .expect("Headless Composer parity thread panicked");

    peer_desktop_nsh::state_wave4::handle_wave4_worker_command(
        &rpc,
        &bridge,
        peer_desktop_nsh::state::AppCommand::UpdateModelRouting {
            slot_id: "session_worker".into(),
            binding: RuntimeBinding {
                kind: "peer".into(),
                model: Some(DEEPSEEK_UUID.into()),
                ..Default::default()
            },
        },
    )
    .await;
    assert_eq!(bridge.snapshot().command_error, None);
    assert_eq!(
        rpc.runtime_delete(2, "open-work").await.unwrap()["revision"],
        3
    );
    let mut saved = bridge.snapshot().settings_state;
    saved.glass_opacity = 91;
    saved.body_font_size = 17;
    saved.code_font_size = 12;
    saved.system_instructions = "以中文回复".into();
    saved.shortcuts[0].accelerator = "CmdOrCtrl+Shift+U".into();
    saved.memory_auto_organize = false;
    saved.memory_preference_learning = false;
    saved.git_branch_prefix = "test/".into();
    peer_desktop_nsh::state_wave4::handle_wave4_worker_command(
        &rpc,
        &bridge,
        peer_desktop_nsh::state::AppCommand::SaveFullSettings(saved),
    )
    .await;
    rpc.update_appearance_mode(SettingsAppearanceMode::Dark)
        .await
        .unwrap();
    use peer_desktop_nsh::{state::AppCommand, state_wave4::handle_wave4_worker_command};
    for cmd in [
        AppCommand::SetEmergencyStopHotkey("CmdOrCtrl+Shift+K".into()),
        AppCommand::SetUsageCurrency("USD".into()),
        AppCommand::RefreshOsPermissions,
        AppCommand::ExportRedactedDiagnostics,
    ] {
        handle_wave4_worker_command(&rpc, &bridge, cmd).await;
        assert_eq!(bridge.snapshot().command_error, None);
    }
    let center = bridge.snapshot().update_center;
    let path = center.export_path.unwrap();
    let data = fs::read_to_string(&path).unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(data, center.last_exported_diagnostics.unwrap());
    assert!(!data.contains(DEEPSEEK_UUID) && !data.contains("/Users/"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&data).unwrap()["schemaVersion"],
        1
    );
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SubmitOAuthCode {
            session_id: "expired".into(),
            code: "never-log".into(),
        },
    )
    .await;
    assert!(bridge.snapshot().command_error.is_some());
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::DecideAutomationProposal {
            proposal_id: "expired".into(),
            approve: true,
        },
    )
    .await;
    assert!(bridge.snapshot().command_error.is_some());
    #[cfg(debug_assertions)]
    {
        let b = RuntimeBridge::updater_settings_bridge(rpc.clone());
        b.send_worker_command(AppCommand::SetUpdateAutoCheck(false));
        b.send_worker_command(AppCommand::SetUpdateChannel(
            UpdateChannelPreference::Stable,
        ));
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while b.snapshot().update_center.channel != UpdateChannelPreference::Stable {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
    rpc.shutdown(true)
        .await
        .expect("graceful shutdown of real peer-native");
    let reopened = PeerRpcClient::connect(cfg).await.unwrap();
    let raw = reopened.get_settings_raw().await.unwrap();
    assert_eq!(raw["appearance"]["density"], "compact");
    assert_eq!(raw["emergencyStopHotkey"], "CmdOrCtrl+Shift+K");
    assert_eq!(raw["usageCurrency"], "USD");
    assert_eq!(raw["shortcuts"]["global_search"], "CmdOrCtrl+Shift+U");
    assert_eq!(raw["systemInstructions"], "以中文回复");
    assert_eq!(raw["git"]["branchPrefix"], "test/");
    assert_eq!(raw["memory"]["autoCurate"], false);
    assert_eq!(raw["memory"]["learnPreferences"], false);
    assert_eq!(
        reopened.vault_global_rules_get().await.unwrap()["content"],
        ""
    );
    #[cfg(debug_assertions)]
    {
        assert_eq!(raw["updateChannel"], "stable");
        assert_eq!(raw["updateAutoCheck"], false);
    }
    let mut restored = peer_desktop_nsh::rpc::FullSettingsState::default();
    peer_desktop_nsh::rpc::apply_settings_json(&mut restored, Some(&raw), None);
    assert_eq!(restored.glass_opacity, 91);
    assert_eq!((restored.body_font_size, restored.code_font_size), (17, 12));
    assert_eq!(restored.appearance_mode, SettingsAppearanceMode::Dark);
    let routing = reopened.model_routing_get().await.unwrap();
    assert_eq!(
        routing
            .pointer("/routing/roles/session_worker/target/modelId")
            .unwrap(),
        DEEPSEEK_UUID
    );
    reopened.shutdown(true).await.unwrap();
}

#[tokio::test]
async fn clean_settings_and_drawer_use_real_core_contracts() {
    let Some(binary) = locate_peer_native_binary() else {
        eprintln!("peer-native unavailable");
        return;
    };
    let tmp = TempDir::new().unwrap();
    let cfg = LocalCoreClientConfig::new(tmp.path())
        .with_transport(TransportMode::Stdio)
        .with_binary_path(binary)
        .with_client_info("peer-desktop", env!("CARGO_PKG_VERSION"))
        .with_heartbeat_interval(None)
        .with_reverse_host(build_nsh_reverse_host_handler(|_| Ok(()), |_| {}));
    let rpc = PeerRpcClient::connect(cfg).await.unwrap();
    let ws = rpc.ensure_global_bot().await.unwrap().workspace_id;
    let bridge = RuntimeBridge::updater_settings_bridge(rpc.clone());
    hydrate_wave4_domains_rpc(&rpc, &bridge).await;
    let snap = bridge.snapshot();
    assert_eq!(snap.runtime_directory.entries[0].display_name, "Peer Core");
    assert!(snap.runtime_directory.entries[0].is_builtin);
    assert!(snap.runtime_directory.manifests.len() >= 11);
    assert!(!snap.runtime_directory.load_failed);
    assert!(
        snap.runtime_catalog
            .engines
            .iter()
            .any(|e| e.kind == "peer")
    );
    assert_eq!(snap.model_routing.roles.len(), 8);
    assert_eq!(snap.usage_state.total_tokens, 0);
    assert!(!snap.security_state.computer_use_enabled);
    assert!(snap.remote_access.unavailable);
    assert_eq!(
        rpc.runtime_pool_release_all().await.unwrap()["releasedCount"],
        0
    );
    for method in [
        "settings.get",
        "classic.llm.providers.groups",
        "classic.llm.providers.list",
        "classic.llm.catalog",
        "model_routing.get",
        "usage.snapshot",
        "classic.usage.stats",
        "sandbox.status",
        "sandbox.hooks.list",
        "vault.rules.list",
        "vault.global_rules.get",
        "classic.skills.list",
        "classic.mcp.listInstalled",
        "classic.mcp.listCapabilities",
        "routine.list",
        "routine.runtime_state",
    ] {
        rpc.inner()
            .request(method, json!({}))
            .await
            .unwrap_or_else(|_| panic!("{method} failed"));
    }
    assert!(rpc.usage_daily("1m").await.unwrap()["days"].is_array());
    assert!(rpc.computer_use_policy_get().await.unwrap()["policy"].is_object());
    let mem = rpc.bot_memory(&ws).await.unwrap();
    let receipt = rpc
        .project_memory_set_switches(&ws, mem.global_memory_enabled, false, &mem)
        .await
        .unwrap();
    assert_eq!(receipt["ok"], true);
    assert!(!rpc.bot_memory(&ws).await.unwrap().project_memory_enabled);
    rpc.shutdown(true).await.unwrap();
}
