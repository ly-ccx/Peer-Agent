//! Selection previews never become execution or permission facts.
#![forbid(unsafe_code)]
use super::{AppCommand, RuntimeBinding, RuntimeSnapshot};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

impl RuntimeSnapshot {
    /// Both direct-chat selectors address the stable logical thread. Never send a display placeholder.
    pub(crate) fn main_runtime_conversation_id(&self, ws: &str) -> Option<String> {
        let bot = self.bots.iter().find(|b| b.workspace_id == ws)?;
        std::iter::once(bot.logical_conversation_id.as_str())
            .chain(
                self.conversations
                    .get(ws)
                    .map(|c| c.logical_conversation_id.as_str()),
            )
            .find(|id| !id.trim().is_empty() && !id.starts_with("bot:"))
            .map(str::to_owned)
    }
}

pub(super) fn bind(s: &mut RuntimeSnapshot, ws: &str, cid: Option<&str>, binding: &RuntimeBinding) {
    if cid.is_some() && cid != s.main_runtime_conversation_id(ws).as_deref() {
        return;
    }
    if let Some(bot) = s.bots.iter_mut().find(|b| b.workspace_id == ws) {
        bot.active_runtime_binding = Some(binding.clone());
    }
    if let Some(conv) = s.conversations.get_mut(ws)
        && cid.is_none_or(|id| {
            conv.logical_conversation_id.is_empty() || id == conv.logical_conversation_id
        })
    {
        conv.active_runtime = Some(binding.clone());
    }
}

pub(super) fn previews(cmd: &AppCommand) -> bool {
    matches!(
        cmd,
        AppCommand::SwitchConversationRuntime { .. }
            | AppCommand::UpdateModelRouting { .. }
            | AppCommand::RemoveProviderModel { .. }
            | AppCommand::SetDefaultProviderModel { .. }
    )
}
pub(super) fn preview(s: &mut RuntimeSnapshot, cmd: &AppCommand) {
    match cmd {
        AppCommand::RemoveProviderModel { provider_id, .. }
        | AppCommand::SetDefaultProviderModel { provider_id, .. } => {
            let group_id = match cmd {
                AppCommand::SetDefaultProviderModel { group_id, .. } => group_id,
                AppCommand::RemoveProviderModel { edit, .. } => {
                    let Some(old) = &edit.original else { return };
                    if edit.source != s.edits.source
                        || old.catalog != s.edits.catalog
                        || s.edits.catalog.is_none()
                    {
                        return;
                    }
                    &old.group
                }
                _ => return,
            };
            if let AppCommand::SetDefaultProviderModel {
                expected, source, ..
            } = cmd
                && (*source != s.edits.source
                    || s.edits.catalog.is_none()
                    || s.edits.uncertain
                    || s.edits
                        .conditions
                        .get(provider_id)
                        .is_none_or(|c| &c.complete != expected)
                    || !s.providers.iter().any(|group| {
                        group.group_id == *group_id
                            && group.model_entries.iter().any(|row| row.id == *provider_id)
                    }))
            {
                return;
            }
            let remove = matches!(cmd, AppCommand::RemoveProviderModel { .. });
            for p in &mut s.providers {
                if remove {
                    if p.group_id != *group_id {
                        continue;
                    }
                    p.model_entries.retain(|m| m.id != *provider_id);
                    p.model_count = p.model_entries.len();
                    p.models = p.model_entries.iter().map(|m| m.label.clone()).collect();
                } else {
                    for m in &mut p.model_entries {
                        m.is_default = m.id == *provider_id;
                    }
                }
                p.is_default = p.model_entries.iter().any(|m| m.is_default);
            }
            for engine in s
                .runtime_catalog
                .engines
                .iter_mut()
                .filter(|e| e.kind == "peer")
            {
                if remove {
                    engine.models.retain(|m| !m.matches_key(provider_id));
                } else {
                    for m in &mut engine.models {
                        m.is_default = m.matches_key(provider_id);
                    }
                }
            }
        }

        AppCommand::SwitchConversationRuntime {
            workspace_id,
            conversation_id,
            binding,
            ..
        } => bind(
            s,
            workspace_id,
            conversation_id.as_deref(),
            &binding.sanitized_for_rpc(),
        ),
        AppCommand::UpdateModelRouting {
            slot_id, binding, ..
        } => match slot_id.as_str() {
            "primary" => s.model_routing.primary = binding.clone(),
            "fallback" => s.model_routing.fallback = Some(binding.clone()),
            _ => {
                if let Some(role) = s
                    .model_routing
                    .roles
                    .iter_mut()
                    .find(|r| r.role_id == *slot_id)
                {
                    role.binding = binding.clone();
                }
            }
        },
        _ => {}
    }
}

// The Core issues exactly one identity-only notification of each shape per
// successful setRuntime. Coalesce only that many identical invalidations.
// A concurrent identical event still leaves an extra invalidation to reconcile.
#[derive(Default)]
pub(super) struct Echoes(Vec<(&'static str, Value, Instant)>);
impl Echoes {
    pub(super) fn record(&mut self, ws: &str) {
        let until = Instant::now() + Duration::from_secs(5);
        self.0.push((
            "project.bot.conversationChanged",
            json!({"workspaceId":ws}),
            until,
        ));
        self.0
            .push(("project.bot.changed", json!({"workspaceIds":[ws]}), until));
    }
    pub(super) fn consume(&mut self, method: &str, params: &Value) -> bool {
        let now = Instant::now();
        self.0.retain(|x| x.2 > now);
        if let Some(i) = self
            .0
            .iter()
            .position(|(m, p, _)| *m == method && p == params)
        {
            self.0.swap_remove(i);
            return true;
        }
        false
    }
}

pub(super) fn rejection(code: &str, zh: bool) -> String {
    let (cn, en) = match code {
        "BOT_TURN_IN_FLIGHT" => (
            "当前对话还有回复、待发送消息或审批，处理完后再切换。",
            "Finish pending replies, messages or approvals before switching.",
        ),
        "UPGRADE_REQUIRED" | "NOT_FOUND" => (
            "当前对话已变更，请重新打开后再切换。",
            "This conversation changed. Reopen it before switching.",
        ),
        "invalid_runtime_binding" | "INVALID_INPUT" => (
            "所选模型或思考力度无效，请重新选择。",
            "Choose a valid model and reasoning level.",
        ),
        "RUNTIME_INSTANCE_NOT_FOUND"
        | "runtime_instance_manifest_mismatch"
        | "RUNTIME_INSTANCE_DISABLED" => (
            "找不到可用的执行引擎，请在设置中检查。",
            "Check that this engine is enabled in Settings.",
        ),
        "runtime_scope_mismatch" => (
            "此引擎不支持直接对话。",
            "This engine does not support direct chat.",
        ),
        "model_selection_ambiguous" => (
            "多个渠道提供同名模型，请指定渠道。",
            "Select the provider for this model.",
        ),
        "model_not_configured"
        | "model_selection_unavailable"
        | "runtime_model_outside_scope"
        | "runtime_selection_unavailable" => (
            "当前渠道没有可用的这个模型，请检查渠道和模型。",
            "This model is unavailable on the selected provider.",
        ),
        "runtime_effort_unavailable" | "model_effort_unsupported" => (
            "该模型不支持所选思考力度。",
            "Unsupported reasoning effort.",
        ),
        "timeout" => (
            "切换等待超时，正在重新读取当前模型。",
            "Switch timed out. Checking the current model.",
        ),
        "runtime_account_unverified" | "runtime_config_dir_unavailable" => (
            "请在设置中检查引擎账号和配置目录。",
            "Check the engine account and configuration folder in Settings.",
        ),
        _ => (
            "模型切换未生效，已恢复上次选择。",
            "Could not switch models. Check the engine configuration.",
        ),
    };
    let reason = if zh { cn } else { en };
    if code.len() <= 64
        && code.contains('_')
        && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        format!("{reason}（{code}）")
    } else {
        reason.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        rpc::SettingsSection,
        state::{RuntimeBridge, ShellViewMode},
        state_wave4::apply_wave4_verification_fixture,
        ui::shell::{ShellProps, peer_shell_with_bridge},
    };
    use nsh_core::{
        geometry::{Size, px},
        prelude::*,
    };
    use std::sync::{Arc, OnceLock};
    #[test]
    fn queued_thumbnail_survives_until_persisted_history_supersedes_it() {
        use crate::{rpc::decode_read_conversation, state::merge_conversation_page};
        let mut conversation = Default::default();
        let page = |mut v: serde_json::Value| {
            if v.get("ok").is_none() {
                v["ok"] = json!(true);
            }
            decode_read_conversation(serde_json::from_value(v).unwrap())
        };
        merge_conversation_page(
            &mut conversation,
            page(
                json!({"messages":[{"id":"a","role":"user","inputId":"a","attachments":[{"id":"img1","name":"img.png","kind":"image","dataUrl":"data:image/png;base64,AAAA"}]}]}),
            ),
            false,
        );
        merge_conversation_page(
            &mut conversation,
            page(json!({"pendingInputs":[{"inputId":"a"}]})),
            false,
        );
        assert!(conversation.messages[0].attachments[0].data_url.is_some());
        merge_conversation_page(
            &mut conversation,
            page(
                json!({"messages":[{"id":"persisted-a","role":"user","inputId":"a","attachments":[{"id":"img1","name":"img.png","kind":"image","blobDigest":"saved","localPath":"/untrusted/path"}]}],"pendingInputs":[{"inputId":"a"}]}),
            ),
            false,
        );
        assert_eq!(conversation.messages.len(), 1);
        let saved = &conversation.messages[0].attachments[0];
        assert_eq!(saved.blob_digest.as_deref(), Some("saved"));
        assert!(saved.local_path.is_none());
    }

    #[test]
    fn r30_group_selection_never_replaces_a_direct_bot_or_role() {
        let mut s = RuntimeSnapshot::default();
        s.bots.push(crate::rpc::BotListItem {
            workspace_id: "ws".into(),
            ..Default::default()
        });
        s.conversations
            .entry("ws".into())
            .or_default()
            .logical_conversation_id = "logical".into();
        let a = RuntimeBinding {
            kind: "codex".into(),
            instance_id: Some("codex-a".into()),
            model: Some("A".into()),
            effort: Some("high".into()),
            ..Default::default()
        };
        let before = s.model_routing.clone();
        bind(&mut s, "ws", Some("logical"), &a);
        bind(&mut s, "ws", Some("group"), &RuntimeBinding::default());
        assert_eq!(s.bots[0].active_runtime_binding.as_ref(), Some(&a));
        assert_eq!(s.conversations["ws"].active_runtime.as_ref(), Some(&a));
        assert_eq!(s.model_routing, before);
    }

    #[test]
    fn runtime_pick_notifications_are_exact_and_single_use() {
        let mut echoes = Echoes::default();
        echoes.record("a");
        assert!(!echoes.consume("project.bot.changed", &json!({"workspaceIds":["b"]})));
        assert!(!echoes.consume(
            "project.bot.conversationChanged",
            &json!({"workspaceId":"a","conversationId":"different"})
        ));
        for (m, p) in [
            ("project.bot.changed", json!({"workspaceIds":["a"]})),
            (
                "project.bot.conversationChanged",
                json!({"workspaceId":"a"}),
            ),
        ] {
            assert!(echoes.consume(m, &p));
            assert!(!echoes.consume(m, &p));
        }
    }

    #[test]
    fn runtime_pick_preserves_native_nodes_until_confirmation_or_rollback() {
        static B: OnceLock<Arc<RuntimeBridge>> = OnceLock::new();
        let bridge = B.get_or_init(RuntimeBridge::new_isolated);
        bridge.update_snapshot(|s| {
            apply_wave4_verification_fixture(s);
            s.ready = true;
            s.model_routing.primary.model = Some("claude-sonnet-4-6".into());
            s.model_routing.roles.clear();
            s.runtime_catalog.engines[1].instance_id = Some("codex-test".into());
            s.runtime_catalog.engines[1].models[1].supports_fast_mode = true;
            for bot in &mut s.bots {
                if bot.is_global() {
                    bot.profile.display_name = "测试".into();
                    bot.name = Some("测试".into());
                }
            }
        });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        *bridge.worker_tx.lock().unwrap() = Some(tx);
        #[component]
        fn Composer() -> impl IntoElement {
            peer_shell_with_bridge(ShellProps::default(), B.get().unwrap().clone())
        }
        #[component]
        fn Routing() -> impl IntoElement {
            peer_shell_with_bridge(
                ShellProps {
                    initial_view_mode: ShellViewMode::SettingsCenter,
                    initial_settings_section: SettingsSection::Runtimes,
                    ..Default::default()
                },
                B.get().unwrap().clone(),
            )
        }
        for (settings, root) in [
            (false, nsh_testing::windowed_root::<Composer>()),
            (true, nsh_testing::windowed_root::<Routing>()),
        ] {
            let mut config = nsh_engine::EngineConfig::new(root);
            config.viewport = Size::new(px(1280.), px(860.));
            let mut app = nsh_testing::Headless::start(config).unwrap();
            app.first_render().unwrap();
            app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
                .expect("startup must release the controls before the first press");
            let anchor = if settings {
                app.press("id:engine-defaults-trigger").unwrap();
                app.wait_for("默认与限流备选").unwrap();
                app.wait_for("改即自动保存").unwrap();
                app.wait_for("不影响已有 Bot").unwrap();
                app.wait_for("超额时自动兜底").unwrap();
                "id:engine-defaults-trigger"
            } else {
                "移除引用"
            };
            let id = app.screen().id(anchor).unwrap();
            let scrolls = |app: &nsh_testing::Headless| {
                app.screen()
                    .layout_nodes()
                    .into_iter()
                    .filter(|n| n.scroll.is_some())
                    .map(|n| n.id)
                    .collect::<std::collections::HashSet<_>>()
            };
            let before = scrolls(&app);
            if !settings {
                let input = "给 测试 发消息，Enter 发送，Shift+Enter 换行…";
                let tmp = tempfile::tempdir().unwrap();
                let path = tmp.path().join("Application Support");
                std::fs::create_dir(&path).unwrap();
                let file = path.join("shot.png");
                let png = nsh_core::image::rgba_png(1, 1, &[229, 57, 53, 255]);
                std::fs::write(&file, &png).unwrap();
                app.paste(input, &nsh_core::PasteEvent::new("草稿"))
                    .unwrap();
                let mut event = nsh_core::PasteEvent::new(file.to_str().unwrap());
                event
                    .uris
                    .push(format!("file://{}", file.display()).replace(' ', "%20"));
                app.paste(input, &event).unwrap();
                app.wait_for("移除 shot.png").unwrap();
                let mut bitmap = nsh_core::PasteEvent::new("");
                bitmap
                    .files
                    .push(nsh_core::PastedFile::new("bitmap.png", "image/png", png));
                app.paste(input, &bitmap).unwrap();
                app.wait_for("移除 bitmap.png").unwrap();
                assert_eq!(app.screen().input_text(input).unwrap(), Some("草稿"));
                assert!(
                    app.screen().layout_nodes().iter().any(
                        |n| n.kind == nsh_core::ViewKind::Image && n.bounds.size.width.0 >= 56.
                    )
                );
            }
            // Let the pasted draft's optional 450 ms prediction fire before
            // clearing setup commands and checking the exact selection FIFO.
            if !settings {
                app.wait(std::time::Duration::from_millis(500)).unwrap();
            }
            while rx.try_recv().is_ok() {}
            app.press("Claude Sonnet 4.6 · 高").unwrap();
            app.press("id:runtime-engine-local:codex").unwrap();
            let model_scrolls = scrolls(&app);
            app.press("GPT-5.3 Codex").unwrap();
            app.wait_for("GPT-5.3 Codex").unwrap();
            assert_eq!(app.screen().id(anchor).unwrap(), id);
            assert!(before.is_subset(&scrolls(&app)));
            assert_eq!(model_scrolls, scrolls(&app));
            app.wait_for("GPT-5.3 Codex · 高").unwrap();
            let engine = app.screen().id("id:runtime-picker-models").unwrap();
            app.wait_for("id:fast-mode").unwrap();
            app.press("id:fast-mode").unwrap();
            app.wait_for("id:fast-indicator").unwrap();
            app.press("中").unwrap();
            app.wait_for("GPT-5.3 Codex · 中").unwrap();
            assert_eq!(app.screen().id("id:runtime-picker-models").unwrap(), engine);
            assert_eq!(app.screen().id(anchor).unwrap(), id);
            app.press_key("Escape").unwrap();
            app.wait_for_gone("id:runtime-picker-models", Duration::from_millis(500))
                .unwrap();
            assert_eq!(before, scrolls(&app));
            for (effort, fast) in [("high", false), ("high", true), ("medium", true)] {
                let pick = rx.try_recv().unwrap();
                let b = match pick {
                    AppCommand::SwitchConversationRuntime { binding, .. } if !settings => binding,
                    AppCommand::UpdateModelRouting { binding, .. } if settings => binding,
                    other => panic!("unexpected {other:?}"),
                };
                assert_eq!(b.effort.as_deref(), Some(effort));
                assert_eq!(b.fast_mode.unwrap_or_default(), fast);
                assert!(
                    !bridge.presentation_snapshot().runtime_catalog.engines[1]
                        .models
                        .is_empty()
                );
                bridge.settle_pick();
            }
            assert!(rx.try_recv().is_err());
            app.wait_for("Claude Sonnet 4.6").unwrap();
            assert_eq!(app.screen().id(anchor).unwrap(), id);
            if settings {
                app.press_key("Escape").unwrap();
                app.wait_for_gone("id:engine-defaults-panel", Duration::from_millis(500))
                    .unwrap();
                assert_eq!(app.screen().id(anchor).unwrap(), id);
            }
        }
    }
}
