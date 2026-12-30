//! Opt-in, isolated Retina regression scene for the composer and runtime menu.
use super::*;
use crate::rpc::{RuntimeBinding, RuntimeEngineOption, RuntimeModelOption};
use crate::ui::composer::attachments::attachments_from_paste;
use platform::objc2_app_kit::{NSAccessibility, NSTextView};

pub(super) fn prepare(snapshot: &mut crate::state::RuntimeSnapshot, images: bool, dir: &Path) {
    // Retain the isolated Core's identity across fixture changes. A local path
    // thumbnail requires the same registered editor and access as a real draft.
    let global = snapshot.bots.iter().find(|b| b.is_global()).cloned();
    apply_wave2_verification_fixture(snapshot);
    let engines = &mut snapshot.runtime_catalog.engines;
    let codex = &mut engines[1];
    codex.display_name = "Codex CLI".into();
    codex
        .supported_efforts
        .extend(["ultra".into(), "persistent".into()]);
    codex.models = [
        "gpt-5.6-luna",
        "gpt-6-astra",
        "gpt-6-luna",
        "gpt-6-sol",
        "gpt-6.1-sol",
        "gpt-6.1-terra",
        "gpt-6.2-astra",
        "gpt-6.2-sol",
        "gpt-6.3-astra",
        "gpt-6.3-sol",
    ]
    .into_iter()
    .map(|name| RuntimeModelOption {
        id: name.into(),
        label: name.into(),
        supported_efforts: codex.supported_efforts.clone(),
        default_effort: Some("medium".into()),
        is_default: name == "gpt-6.3-astra",
        ..Default::default()
    })
    .collect();
    engines.splice(
        2..3,
        [
            ("cursor_agent", "Cursor Agent"),
            ("antigravity_acp", "Google Antigravity"),
        ]
        .map(|(kind, name)| RuntimeEngineOption {
            kind: kind.into(),
            id: kind.into(),
            display_name: name.into(),
            ..Default::default()
        }),
    );
    let bot = snapshot.bots.iter_mut().find(|b| b.is_global()).unwrap();
    if let Some(live) = global.filter(|live| live.workspace_id == bot.workspace_id) {
        bot.bot_id = live.bot_id;
        bot.profile.registration_id = live.profile.registration_id;
    }
    let thread = snapshot.conversations.get_mut(&bot.workspace_id).unwrap();
    thread.active_runtime = Some(RuntimeBinding {
        kind: "codex".into(),
        instance_id: Some("local:codex".into()),
        model: Some("gpt-6.3-astra".into()),
        effort: Some("medium".into()),
        ..Default::default()
    });
    thread.draft_quote = None;
    thread.draft_attachments.clear();
    thread.needs_you_banner = None;
    thread.messages.clear();
    if images {
        // The picker owns an empty draft. Mount the attachment fixture as a
        // separate conversation so restoring that draft cannot hide the images.
        bot.logical_conversation_id = "capture-composer-images".into();
        thread.logical_conversation_id = bot.logical_conversation_id.clone();
        let rgba: Vec<u8> = (0..640 * 360)
            .flat_map(|i| {
                if i % 640 < 320 {
                    [229, 57, 53, 255]
                } else {
                    [30, 136, 229, 255]
                }
            })
            .collect();
        let png = nsh_core::image::rgba_png(640, 360, &rgba);
        let path = dir.join("Application Support").join("color file.png");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if path.exists() {
            assert_eq!(fs::read(&path).unwrap(), png);
        } else {
            fs::write(&path, &png).unwrap();
        }
        let mut bitmap = nsh_core::PasteEvent::new("");
        bitmap
            .files
            .push(nsh_core::PastedFile::new("bitmap.png", "image/png", png));
        for event in [bitmap, nsh_core::PasteEvent::new(path.to_str().unwrap())] {
            let (items, large) = attachments_from_paste(&event, "paste");
            assert!(!large && items.len() == 1);
            thread.draft_attachments.extend(items);
        }
        thread.messages.push(crate::rpc::ConversationMessage {
            id: "sent".into(),
            role: crate::rpc::ConversationRole::User,
            attachments: thread.draft_attachments.clone(),
            ..Default::default()
        });
    }
}

/// Observe availability without performing a press or changing focus.
pub(super) fn has_control(view: &NSView, label: &str) -> bool {
    if view
        .accessibilityLabel()
        .is_some_and(|s| s.to_string() == label)
    {
        return true;
    }
    let children = view.subviews();
    (0..children.len())
        .rev()
        .any(|i| has_control(&children.objectAtIndex(i), label))
}

pub(super) fn operate(view: &NSView, window: &NSWindow, target: &str) -> bool {
    if matches!(target, "focus" | "queue-draft" | "multiline-draft") {
        if let Some(editor) = view.downcast_ref::<NSTextView>()
            && editor.isEditable()
        {
            if target != "focus" {
                editor.setString(&platform::objc2_foundation::NSString::from_str(
                    if target == "multiline-draft" {
                        "再帮我核对一下：\n安装包版本\n签名状态\n更新说明"
                    } else {
                        "再帮我对比一下这张图的配色。"
                    },
                ));
                editor.didChangeText();
                return true;
            }
            return window.makeFirstResponder(Some(editor))
                && window.firstResponder().is_some_and(|r| {
                    std::ptr::eq(&*r, editor as &platform::objc2_app_kit::NSResponder)
                });
        }
    } else if view
        .accessibilityLabel()
        .is_some_and(|s| s.to_string() == target)
        && view.accessibilityPerformPress()
    {
        return true;
    }
    let children = view.subviews();
    (0..children.len())
        .rev()
        .any(|i| operate(&children.objectAtIndex(i), window, target))
}

pub(super) fn glass_count(view: &NSView) -> usize {
    let glass = std::iter::successors(Some(view.class()), |class| class.superclass())
        .any(|class| class.name().to_bytes() == b"NSGlassEffectView");
    if glass && env::var("PEER_NSH_CAPTURE_SUITE").is_ok_and(|suite| suite.starts_with("r24-")) {
        eprintln!(
            "NSGlassEffectView bounds={:?} alpha={}",
            view.bounds(),
            view.alphaValue()
        );
    }
    usize::from(glass)
        + view
            .subviews()
            .iter()
            .map(|v| glass_count(&v))
            .sum::<usize>()
}

pub(super) fn settings_specs(usage: bool) -> Vec<ShotSpec> {
    use FrostTheme::{Obsidian, Paper};
    use SettingsSection::*;
    let scenes: &[(&str, &str, FrostTheme, Option<SettingsSection>)] = if usage {
        &[
            ("usagePaper", "usage-paper-2x.png", Paper, Some(Usage)),
            ("trendPaper", "trend-paper-2x.png", Paper, Some(Usage)),
            ("quotaPaper", "quota-paper-2x.png", Paper, None),
            (
                "usageObsidian",
                "usage-obsidian-2x.png",
                Obsidian,
                Some(Usage),
            ),
            (
                "trendObsidian",
                "trend-obsidian-2x.png",
                Obsidian,
                Some(Usage),
            ),
            ("quotaObsidian", "quota-obsidian-2x.png", Obsidian, None),
        ]
    } else {
        &[
            (
                "providersPaper",
                "providers-paper-2x.png",
                Paper,
                Some(Providers),
            ),
            (
                "runtimesPaper",
                "runtimes-paper-2x.png",
                Paper,
                Some(Runtimes),
            ),
            (
                "shortcutsPaper",
                "shortcuts-paper-2x.png",
                Paper,
                Some(Shortcuts),
            ),
            (
                "appearancePaper",
                "appearance-paper-2x.png",
                Paper,
                Some(Appearance),
            ),
            (
                "defaultsPaper",
                "defaults-paper-2x.png",
                Paper,
                Some(Runtimes),
            ),
            (
                "providersObsidian",
                "providers-obsidian-2x.png",
                Obsidian,
                Some(Providers),
            ),
            (
                "runtimesObsidian",
                "runtimes-obsidian-2x.png",
                Obsidian,
                Some(Runtimes),
            ),
            (
                "shortcutsObsidian",
                "shortcuts-obsidian-2x.png",
                Obsidian,
                Some(Shortcuts),
            ),
            (
                "appearanceObsidian",
                "appearance-obsidian-2x.png",
                Obsidian,
                Some(Appearance),
            ),
            (
                "defaultsObsidian",
                "defaults-obsidian-2x.png",
                Obsidian,
                Some(Runtimes),
            ),
        ]
    };
    scenes
        .iter()
        .map(|&(key, file, theme, settings_section)| ShotSpec {
            key,
            file,
            theme,
            settings_section,
            mode: if settings_section.is_some() {
                ShellViewMode::SettingsCenter
            } else {
                ShellViewMode::Main
            },
            select_group: None,
            select_bot_idx: Some(0),
            popover: CapturePopoverMode::None,
            right_route: None,
            bot_drawer_open: false,
        })
        .collect()
}

pub(super) fn prepare_actions(s: &mut crate::state::RuntimeSnapshot, dir: &Path) {
    prepare(s, false, dir);
    let bot = &mut s.bots[1];
    let ws = bot.workspace_id.clone();
    bot.name = Some("大皮".into());
    bot.profile.display_name = "大皮".into();
    bot.state = crate::rpc::BotStateSummary {
        running: 1,
        ..Default::default()
    };
    bot.preview = "正在核对最新的构建记录".into();
    for ((row, item), title) in bot
        .active_sessions
        .iter_mut()
        .zip(&mut s.projections.get_mut(&ws).unwrap().items)
        .zip(["确认发布说明", "核对最新的构建记录"])
    {
        row.title = title.into();
        item.display = None;
        item.title = title.into();
    }
    s.conversations.insert(ws,crate::state::ConversationThreadState{
        read:crate::state::reads::Window::ready(),
        active_runtime:Some(RuntimeBinding{kind:"codex".into(),model:Some("gpt-6.3-astra".into()),effort:Some("high".into()),..Default::default()}),
        messages:crate::rpc::decode_read_conversation(serde_json::from_value(json!({"ok":true,"messages":[{
            "id":"example","kind":"agent_reply","createdAt":"2026-12-21T07:16:22Z",
            "content":"我整理好了本次更新的发布说明，重点包括消息引用、代码复制和工作进度提示。",
            "meta":{"runtimeKind":"codex","modelId":"gpt-6.3-astra","effort":"high","durationMs":4193,"usage":{"inputTokens":1382,"outputTokens":137,"cacheReadTokens":512,"estimatedCost":"0.0082","currency":"USD"}}
        }]})).unwrap()).messages.into(),..Default::default()
    });
}
