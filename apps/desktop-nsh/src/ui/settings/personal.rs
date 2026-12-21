//! Personal group Settings Center panels (`general`, `appearance`, `instructions`,
//! `shortcuts`), strictly honoring Frost v2 paper-card layering, zero horizontal
//! divider lines, non-blue neutral sliders, ADR 148 Markdown memory, and shortcut
//! recording with explicit menu-shortcut suspension (`recording_shortcut == true`).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, input},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{
        AppearanceDiffStyle, FullSettingsState, SettingsAppearanceMode, ShortcutBinding,
        default_shortcut_bindings,
    },
    ui::{
        controls::{
            frost_slider, frost_switch_on_change, neutral_badge, primary_button, recessed_input,
            secondary_button, segmented_control_on_change, settings_row, settings_section_card,
        },
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_DISPLAY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme,
            RADIUS_CHIP, RADIUS_CONTROL, RADIUS_ROW,
        },
    },
};

/// Formats a hardware [`KeyEvent`] into a canonical accelerator string such as
/// `CmdOrCtrl+Shift+K`, returning `None` for bare modifier presses or `Escape`.
pub fn format_recorded_shortcut(ev: &KeyEvent) -> Option<String> {
    let raw = ev.key.as_str().trim();
    if raw.is_empty()
        || matches!(
            raw,
            "Shift" | "Control" | "Alt" | "Meta" | "Escape" | "Unidentified"
        )
    {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    if ev.modifiers.cmd || ev.modifiers.ctrl {
        parts.push("CmdOrCtrl".to_owned());
    }
    if ev.modifiers.alt {
        parts.push("Alt".to_owned());
    }
    if ev.modifiers.shift {
        parts.push("Shift".to_owned());
    }
    let key_upper = if raw.len() == 1 {
        raw.to_ascii_uppercase()
    } else {
        raw.to_owned()
    };
    parts.push(key_upper);
    Some(parts.join("+"))
}

/// Detects whether `accelerator` conflicts with another shortcut in `bindings`.
pub fn find_shortcut_conflict(
    bindings: &[ShortcutBinding],
    editing_id: &str,
    accelerator: &str,
) -> Option<String> {
    bindings
        .iter()
        .find(|b| b.id != editing_id && b.accelerator.eq_ignore_ascii_case(accelerator))
        .map(|b| b.label_zh.clone())
}

/// Section 1: `general` (Language, default worktree/Git preferences, archive/history entry).
#[allow(clippy::too_many_arguments)]
pub fn general_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    draft: Signal<FullSettingsState>,
    dirty: Signal<bool>,
    locate_git: bool,
    on_set_locale: Rc<dyn Fn(String)>,
    on_save: Rc<dyn Fn(FullSettingsState)>,
    on_open_archive: Rc<dyn Fn()>,
) -> View {
    let p = theme.get().palette();
    let cur = draft.get();
    let lang_sig = signal(if cur.locale.to_ascii_lowercase().starts_with("en") {
        1usize
    } else {
        0usize
    });
    let reply_sig = signal(match cur.reply_language.as_str() {
        "zh-CN" => 1usize,
        "en" => 2usize,
        _ => 0usize,
    });

    let locale_cb = Rc::clone(&on_set_locale);
    let save_cb = Rc::clone(&on_save);
    let archive_cb = Rc::clone(&on_open_archive);

    view()
        .w_full()
        .flex_col()
        .gap(px(24.0))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            text(if zh { "通用" } else { "General" })
                                .text_size(px(FONT_SIZE_DISPLAY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(if zh {
                                "界面语言、默认工作树偏好与历史归档入口。"
                            } else {
                                "Interface language, default worktree preferences, and history archive."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        ),
                )
                .child(primary_button(
                    theme,
                    if zh { "保存设置" } else { "Save changes" },
                    Some(PeerIconName::Check),
                    move || {
                        save_cb(draft.get_untracked());
                        dirty.set(false);
                    },
                )),
        )
        // Language card
        .child(
            settings_section_card(
                theme,
                if zh { "语言与表达" } else { "Language & Reply" },
                Some(
                    if zh {
                        "切换界面语言立即生效，无需重启应用。"
                    } else {
                        "Interface language applies immediately without restarting."
                    }
                    .to_owned(),
                ),
            )
            .child(settings_row(
                theme,
                if zh { "界面语言" } else { "Interface language" },
                Some(
                    if zh {
                        "决定设置中心、侧边栏与工作现场显示语言"
                    } else {
                        "Controls UI chrome, sidebar, and work panel copy"
                    }
                    .to_owned(),
                ),
                segmented_control_on_change(
                    theme,
                    lang_sig,
                    vec![(0usize, "中文".to_owned()), (1usize, "English".to_owned())],
                    Rc::new(move |idx| {
                        let code = if idx == 1 {
                            "en".to_owned()
                        } else {
                            "zh-CN".to_owned()
                        };
                        draft.update(|d| d.locale = code.clone());
                        locale_cb(code);
                    }),
                ),
            ))
            .child(settings_row(
                theme,
                if zh { "默认回复语言" } else { "Default reply language" },
                Some(
                    if zh {
                        "跟随提问语言或固定以中文/英文回复"
                    } else {
                        "Follow prompt language or pin Chinese/English"
                    }
                    .to_owned(),
                ),
                segmented_control_on_change(
                    theme,
                    reply_sig,
                    vec![
                        (0usize, if zh { "自动" } else { "Auto" }.to_owned()),
                        (1usize, "中文".to_owned()),
                        (2usize, "English".to_owned()),
                    ],
                    Rc::new(move |idx| {
                        let val = match idx {
                            1 => "zh-CN",
                            2 => "en",
                            _ => "auto",
                        };
                        draft.update(|d| d.reply_language = val.to_owned());
                        dirty.set(true);
                    }),
                ),
            )),
        )
        // Worktree & Git defaults card (anchored when opened via `git` alias)
        .child(
            settings_section_card(
                theme,
                if zh {
                    "默认工作树与 Git 偏好"
                } else {
                    "Default Worktree & Git"
                },
                Some(
                    if locate_git {
                        if zh {
                            "已通过兼容路由 git 自动定位到此分区。"
                        } else {
                            "Located via compatibility alias 'git'."
                        }
                    } else if zh {
                        "控制新任务书隔离工作树的起点基线与分支命名规范。"
                    } else {
                        "Default starting ref and branch prefix for isolated task worktrees."
                    }
                    .to_owned(),
                ),
            )
            .child(settings_row(
                theme,
                if zh { "默认基线分支" } else { "Default base ref" },
                Some(
                    if zh {
                        "仅作新工作树起点，不会改动主目录当前检出分支"
                    } else {
                        "Used for new task worktrees without changing main checkout"
                    }
                    .to_owned(),
                ),
                view().w(px(260.0)).child(recessed_input(
                    theme,
                    move || draft.with(|d| d.default_worktree_base.clone()),
                    "main",
                    if zh { "默认基线分支" } else { "Default base ref" },
                    move |v| {
                        draft.update(|d| d.default_worktree_base = v.to_owned());
                        dirty.set(true);
                    },
                )),
            ))
            .child(settings_row(
                theme,
                if zh { "分支名前缀" } else { "Branch prefix" },
                Some(
                    if zh {
                        "新建托管工作树分支时自动附加前缀"
                    } else {
                        "Prefix prepended to newly created managed worktree branches"
                    }
                    .to_owned(),
                ),
                view().w(px(260.0)).child(recessed_input(
                    theme,
                    move || draft.with(|d| d.git_branch_prefix.clone()),
                    "feat/",
                    if zh { "分支名前缀" } else { "Branch prefix" },
                    move |v| {
                        draft.update(|d| d.git_branch_prefix = v.to_owned());
                        dirty.set(true);
                    },
                )),
            )),
        )
        // Archive & history entry card
        .child(
            settings_section_card(
                theme,
                if zh { "归档与历史记录" } else { "Archive & History" },
                Some(
                    if zh {
                        "随时回溯已结案任务书、历史对话与审计证据链。"
                    } else {
                        "Review settled matters, archived conversations, and evidence trails."
                    }
                    .to_owned(),
                ),
            )
            .child(settings_row(
                theme,
                if zh {
                    "打开历史与归档面板"
                } else {
                    "Open history & archive"
                },
                Some(
                    if zh {
                        "返回工作现场并直接展开「历史与归档」区域"
                    } else {
                        "Return to the Work Panel with History & Archive expanded"
                    }
                    .to_owned(),
                ),
                secondary_button(
                    theme,
                    if zh { "查看归档" } else { "Open archive" },
                    Some(PeerIconName::Archive),
                    move || archive_cb(),
                ),
            )),
        )
}

/// Section 2: `appearance` (Paper/Obsidian/System segmented control, 3 non-blue neutral
/// sliders for glass translucency, body font size, code font size, and diff style).
#[allow(clippy::too_many_arguments)]
pub fn appearance_settings_view(
    theme: Signal<FrostTheme>,
    glass_opacity: Signal<u8>,
    slider_pending: Signal<bool>,
    snapshot: Signal<crate::state::RuntimeSnapshot>,
    zh: bool,
    draft: Signal<FullSettingsState>,
    dirty: Signal<bool>,
    on_set_theme: Rc<dyn Fn(FrostTheme)>,
    on_save: Rc<dyn Fn(FullSettingsState)>,
) -> View {
    let p = theme.get().palette();
    let cur = draft.get_untracked();

    let mode_sig = signal(match cur.appearance_mode {
        SettingsAppearanceMode::Light => 0usize,
        SettingsAppearanceMode::Dark => 1usize,
        SettingsAppearanceMode::System => 2usize,
    });
    let glass_sig = signal(i32::from(cur.glass_opacity));
    let body_sig = signal(cur.body_font_size);
    let code_sig = signal(cur.code_font_size);
    effect(move || {
        let state = draft.get();
        glass_sig.set(i32::from(state.glass_opacity));
        body_sig.set(state.body_font_size);
        code_sig.set(state.code_font_size);
    });
    // Persist only the slider values. Other edits still belong to Save / Discard.
    let save_sliders: Rc<dyn Fn()> = {
        let save = on_save.clone();
        Rc::new(move || {
            let mut next = snapshot.with_untracked(|s| s.settings_state.clone());
            draft.with_untracked(|d| {
                next.glass_opacity = d.glass_opacity;
                next.body_font_size = d.body_font_size;
                next.code_font_size = d.code_font_size;
            });
            save(next);
        })
    };
    let reset = save_sliders.clone();
    let diff_sig = signal(match cur.diff_style {
        AppearanceDiffStyle::Unified => 0usize,
        AppearanceDiffStyle::Split => 1usize,
    });

    let theme_cb = Rc::clone(&on_set_theme);
    let save_cb = Rc::clone(&on_save);

    view()
        .w_full()
        .flex_col()
        .gap(px(24.0))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            text(if zh { "外观" } else { "Appearance" })
                                .text_size(px(FONT_SIZE_DISPLAY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(if zh {
                                "浅色 Paper / 深色 Obsidian 双主题、中性滑块与代码差异排版。"
                            } else {
                                "Paper / Obsidian matte surfaces, neutral sliders, and diff layout."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        ),
                )
                .child(primary_button(
                    theme,
                    if zh { "保存外观" } else { "Save appearance" },
                    Some(PeerIconName::Check),
                    move || {
                        save_cb(draft.get_untracked());
                        dirty.set(false);
                    },
                )),
        )
        .child(
            settings_section_card(
                theme,
                if zh { "主题模式" } else { "Color Mode" },
                Some(
                    if zh {
                        "Obsidian 严格采用哑光中性石墨色阶（RGB 通道差 <= 7），零偏蓝发紫。"
                    } else {
                        "Obsidian stays matte-neutral graphite (RGB channel spread <= 7) with zero blue cast."
                    }
                    .to_owned(),
                ),
            )
            .child(settings_row(
                theme,
                if zh { "界面配色" } else { "Theme" },
                Some(
                    if zh {
                        "支持浅色 Paper、深色 Obsidian 或跟随系统外观"
                    } else {
                        "Choose Paper light, Obsidian dark, or follow OS appearance"
                    }
                    .to_owned(),
                ),
                segmented_control_on_change(
                    theme,
                    mode_sig,
                    vec![
                        (0usize, if zh { "浅色 Paper" } else { "Paper" }.to_owned()),
                        (1usize, if zh { "深色 Obsidian" } else { "Obsidian" }.to_owned()),
                        (2usize, if zh { "跟随系统" } else { "System" }.to_owned()),
                    ],
                    Rc::new(move |m| {
                        let api_mode = match m {
                            0 => {
                                theme_cb(FrostTheme::Paper);
                                SettingsAppearanceMode::Light
                            }
                            1 => {
                                theme_cb(FrostTheme::Obsidian);
                                SettingsAppearanceMode::Dark
                            }
                            _ => SettingsAppearanceMode::System,
                        };
                        draft.update(|d| d.appearance_mode = api_mode);
                        dirty.set(true);
                    }),
                ),
            )),
        )
        .child(
            settings_section_card(
                theme,
                if zh { "通透度与字号" } else { "Translucency & Type Scale" },
                Some(
                    if zh {
                        "滑块严格采用中性石墨/柔白实心柄，调节后即时预览排版尺度。"
                    } else {
                        "Strictly neutral graphite sliders adjusting glass opacity and typography."
                    }
                    .to_owned(),
                ),
            )
            .child(frost_slider(
                theme,
                if zh { "玻璃通透度" } else { "Glass translucency" },
                glass_sig,
                40,
                100,
                1,
                "%",
                Rc::new(move |val| {
                    slider_pending.set(true);
                    let val = val.clamp(40, 100) as u8;
                    glass_opacity.set(val);
                    draft.update(|d| d.glass_opacity = val);
                }),
                save_sliders.clone(),
            ))
            .child(view().w_full().items_center().child(secondary_button(
                theme,
                if zh { "重置通透度" } else { "Reset translucency" },
                None,
                move || {
                    slider_pending.set(true);
                    glass_sig.set(72);
                    glass_opacity.set(72);
                    draft.update(|d| d.glass_opacity = 72);
                    reset();
                },
            )))
            .child(frost_slider(
                theme,
                if zh { "正文字号" } else { "Body font size" },
                body_sig,
                12,
                18,
                1,
                "pt",
                Rc::new(move |val| {
                    draft.update(|d| d.body_font_size = val);
                    slider_pending.set(true);
                }),
                save_sliders.clone(),
            ))
            .child(frost_slider(
                theme,
                if zh { "代码字号" } else { "Code font size" },
                code_sig,
                11,
                16,
                1,
                "pt",
                Rc::new(move |val| {
                    draft.update(|d| d.code_font_size = val);
                    slider_pending.set(true);
                }),
                save_sliders.clone(),
            )),
        )
        .child(
            settings_section_card(
                theme,
                if zh { "代码差异风格" } else { "Diff Style" },
                Some(
                    if zh {
                        "决定资源工作台与任务书 Diff 默认展示方式。"
                    } else {
                        "Default layout for Workbench and Matter diff views."
                    }
                    .to_owned(),
                ),
            )
            .child(settings_row(
                theme,
                if zh { "默认差异视图" } else { "Default diff layout" },
                None,
                segmented_control_on_change(
                    theme,
                    diff_sig,
                    vec![
                        (0usize, if zh { "统一视图" } else { "Unified" }.to_owned()),
                        (1usize, if zh { "分栏对比" } else { "Split" }.to_owned()),
                    ],
                    Rc::new(move |idx| {
                        let style = if idx == 1 {
                            AppearanceDiffStyle::Split
                        } else {
                            AppearanceDiffStyle::Unified
                        };
                        draft.update(|d| d.diff_style = style);
                        dirty.set(true);
                    }),
                ),
            )),
        )
}

/// Section 3: `instructions` (ADR 148 global instructions + Markdown memory directory & switches).
pub fn instructions_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    draft: Signal<FullSettingsState>,
    dirty: Signal<bool>,
    on_save: Rc<dyn Fn(FullSettingsState)>,
) -> View {
    let p = theme.get().palette();
    let cur = draft.get();
    let auto_org_sig = signal(cur.memory_auto_organize);
    let pref_learn_sig = signal(cur.memory_preference_learning);
    let save_cb = Rc::clone(&on_save);
    let ring = p.focus_ring;

    view()
        .w_full()
        .flex_col()
        .gap(px(24.0))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            text(if zh {
                                "个性化与记忆"
                            } else {
                                "Personalization & Memory"
                            })
                            .text_size(px(FONT_SIZE_DISPLAY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base),
                        )
                        .child(
                            text(if zh {
                                "全局工作指示、本地 Markdown 记忆目录与自动整理策略。"
                            } else {
                                "Global instructions, local Markdown memory directory, and auto-curation."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        ),
                )
                .child(primary_button(
                    theme,
                    if zh { "保存指示与记忆" } else { "Save instructions" },
                    Some(PeerIconName::Check),
                    move || {
                        draft.update(|d| {
                            d.memory_auto_organize = auto_org_sig.get_untracked();
                            d.memory_preference_learning = pref_learn_sig.get_untracked();
                        });
                        save_cb(draft.get_untracked());
                        dirty.set(false);
                    },
                )),
        )
        .child(
            settings_section_card(
                theme,
                if zh { "全局工作指示" } else { "Global Instructions" },
                Some(
                    if zh {
                        "作为受控 System Context Source 注入全部机器人会话（编辑未保存时切换分区将触发保护拦截）。"
                    } else {
                        "Injected as an explicit System Context Source across bots (unsaved edits trigger Guarded Navigation)."
                    }
                    .to_owned(),
                ),
            )
            .child(
                input()
                    .w_full()
                    .min_h(px(120.0))
                    .p(px(12.0))
                    .multiline(true)
                    .rounded(px(RADIUS_CONTROL))
                    .bg(p.control_fill)
                    .text_size(px(FONT_SIZE_BODY))
                    .text_color(p.graphite_base)
                    .placeholder(if zh {
                        "输入你希望所有机器人长期遵守的沟通偏好、工程规范与输出标准…"
                    } else {
                        "Describe coding standards, communication style, and working preferences…"
                    })
                    .placeholder_color(p.graphite_mute)
                    .caret_color(p.graphite_base)
                    .focus_visible(move |s| {
                        s.outline(px(2.0))
                            .outline_offset(px(1.0))
                            .outline_color(ring)
                    })
                    .value(move || draft.with(|d| d.system_instructions.clone()))
                    .on_change(move |v: &str| {
                        draft.update(|d| d.system_instructions = v.to_owned());
                        dirty.set(true);
                    })
                    .label(if zh { "全局指示" } else { "Global instructions" }),
            ),
        )
        .child(
            settings_section_card(
                theme,
                if zh {
                    "Markdown 记忆目录与整理策略"
                } else {
                    "Markdown Memory & Curation"
                },
                Some(
                    if zh {
                        "全部记忆以人类可读的 MEMORY.md 与 topics/*.md 持久化在本地，用户完全可控。"
                    } else {
                        "Stored locally as readable MEMORY.md and topics/*.md files under full user control."
                    }
                    .to_owned(),
                ),
            )
            .child(settings_row(
                theme,
                if zh { "记忆存储目录" } else { "Memory directory" },
                Some(cur.memory_markdown_dir),
                neutral_badge(theme, "MEMORY.md + topics/"),
            ))
            .child(settings_row(
                theme,
                if zh { "自动整理碎片记忆" } else { "Auto-organize memory" },
                Some(
                    if zh {
                        "定期合并重复条目并生成待审阅提案，不会未经确认覆盖核心规则"
                    } else {
                        "Periodically consolidates topic notes into reviewable suggestions"
                    }
                    .to_owned(),
                ),
                frost_switch_on_change(
                    theme,
                    auto_org_sig,
                    if zh { "启用" } else { "Enabled" },
                    Rc::new(move |next| {
                        draft.update(|d| d.memory_auto_organize = next);
                        dirty.set(true);
                    }),
                ),
            ))
            .child(settings_row(
                theme,
                if zh { "偏好学习建议" } else { "Preference learning" },
                Some(
                    if zh {
                        "从明确纠正中提炼候选偏好，提交给你逐条确认或忽略"
                    } else {
                        "Extracts preference candidates from explicit corrections for review"
                    }
                    .to_owned(),
                ),
                frost_switch_on_change(
                    theme,
                    pref_learn_sig,
                    if zh { "启用" } else { "Enabled" },
                    Rc::new(move |next| {
                        draft.update(|d| {
                            d.memory_preference_learning = next;
                        });
                        dirty.set(true);
                    }),
                ),
            )),
        )
}

/// Section 4: `shortcuts` (Click-to-record binding with explicit `recording_shortcut` suspension,
/// conflict warning, and Restore Defaults).
#[allow(clippy::too_many_arguments)]
pub fn shortcuts_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    draft: Signal<FullSettingsState>,
    dirty: Signal<bool>,
    recording_shortcut: Signal<bool>,
    on_save: Rc<dyn Fn(FullSettingsState)>,
) -> View {
    let p = theme.get().palette();
    let recording_id = signal(Option::<String>::None);
    let conflict_notice = signal(Option::<String>::None);
    let save_cb = Rc::clone(&on_save);

    view()
        .w_full()
        .flex_col()
        .gap(px(24.0))
        .on_key_down(move |ev: &KeyEvent| {
            let Some(active_id) = recording_id.get_untracked() else {
                return;
            };
            if ev.key == "Escape" {
                recording_id.set(None);
                recording_shortcut.set(false);
                conflict_notice.set(None);
                return;
            }
            if let Some(accel) = format_recorded_shortcut(ev) {
                let conflict = draft.with_untracked(|d| {
                    find_shortcut_conflict(&d.shortcuts, &active_id, &accel)
                });
                if let Some(other) = conflict {
                    conflict_notice.set(Some(if zh {
                        format!("快捷键 {accel} 与「{other}」冲突，请换一个组合键。")
                    } else {
                        format!("Shortcut {accel} conflicts with '{other}'.")
                    }));
                } else {
                    draft.update(|d| {
                        if let Some(item) = d.shortcuts.iter_mut().find(|s| s.id == active_id) {
                            item.accelerator = accel.clone();
                        }
                    });
                    dirty.set(true);
                    conflict_notice.set(None);
                }
                recording_id.set(None);
                recording_shortcut.set(false);
            }
        })
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            text(if zh { "快捷键" } else { "Keyboard Shortcuts" })
                                .text_size(px(FONT_SIZE_DISPLAY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(if zh {
                                "点击任意组合键进入录音模式（录音期间自动挂起应用菜单快捷键拦截）。"
                            } else {
                                "Click any binding to record a new combo (app menu shortcuts suspend while recording)."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(secondary_button(
                            theme,
                            if zh { "恢复默认" } else { "Restore defaults" },
                            Some(PeerIconName::RestoreHistory),
                            move || {
                                draft.update(|d| d.shortcuts = default_shortcut_bindings());
                                recording_id.set(None);
                                recording_shortcut.set(false);
                                conflict_notice.set(None);
                                dirty.set(true);
                            },
                        ))
                        .child(primary_button(
                            theme,
                            if zh { "保存快捷键" } else { "Save shortcuts" },
                            Some(PeerIconName::Check),
                            move || {
                                recording_id.set(None);
                                recording_shortcut.set(false);
                                dirty.set(false);
                                save_cb(draft.get_untracked());
                            },
                        )),
                ),
        )
        .child(dynamic(move || {
            let pal = theme.get().palette();
            let Some(msg) = conflict_notice.get() else {
                return view();
            };
            view()
                .w_full()
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(RADIUS_ROW))
                .bg(pal.state_warn_soft)
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(peer_icon(PeerIconName::Warning, 14.0, pal.state_warn))
                .child(
                    text(msg)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(pal.graphite_base),
                )
        }))
        .child(dynamic(move || {
            let pal = theme.get().palette();
            let active_rec = recording_id.get();
            let list = draft.with(|d| d.shortcuts.clone());
            let mut card = settings_section_card(
                theme,
                if zh { "全局与协作快捷键" } else { "Global & Workspace Bindings" },
                Some(
                    if active_rec.is_some() {
                        if zh {
                            "正在录制组合键… 按 Esc 取消，菜单快捷键已临时挂起。"
                        } else {
                            "Recording shortcut… Press Esc to cancel (menu interception paused)."
                        }
                    } else if zh {
                        "所有快捷键在桌面端跨页面即时生效，修改冲突将自动拦截提示。"
                    } else {
                        "All shortcuts apply across the desktop shell with automatic conflict checks."
                    }
                    .to_owned(),
                ),
            );

            for sc in list {
                let sid = sc.id.clone();
                let is_rec = active_rec.as_deref() == Some(sid.as_str());
                let title = if zh { sc.label_zh } else { sc.label_en };
                let btn_label = if is_rec {
                    if zh {
                        "请按下组合键…".to_owned()
                    } else {
                        "Press keys…".to_owned()
                    }
                } else {
                    sc.accelerator.clone()
                };
                let hover_bg = pal.control_hover;
                let ring = pal.focus_ring;

                card = card.child(settings_row(
                    theme,
                    title,
                    Some(if zh {
                        format!("默认：{}", sc.default_accelerator)
                    } else {
                        format!("Default: {}", sc.default_accelerator)
                    }),
                    view()
                        .h(px(30.0))
                        .px(px(12.0))
                        .rounded(px(RADIUS_CHIP))
                        .bg(if is_rec {
                            pal.keycap_bg
                        } else {
                            pal.control_fill
                        })
                        .hover(move |s| if is_rec { s } else { s.bg(hover_bg) })
                        .focus_visible(move |s| {
                            s.outline(px(2.0))
                                .outline_offset(px(1.0))
                                .outline_color(ring)
                        })
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_press(move || {
                            if is_rec {
                                recording_id.set(None);
                                recording_shortcut.set(false);
                            } else {
                                conflict_notice.set(None);
                                recording_id.set(Some(sid.clone()));
                                recording_shortcut.set(true);
                            }
                        })
                        .label(btn_label.clone())
                        .child(
                            text(btn_label)
                                .text_size(px(FONT_SIZE_MICRO))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_rec {
                                    pal.keycap_fg
                                } else {
                                    pal.graphite_base
                                }),
                        ),
                ));
            }
            card
        }))
}

#[cfg(test)]
mod slider_tests {
    use super::*;
    use nsh_core::{
        EventKind, EventPayload, NodeId, PointerType, ROOT_ID, Size, TouchEvent, TouchPhase,
        TouchPoint, geometry::point,
    };
    use nsh_testing::Headless;

    #[component]
    fn AppearanceHarness() -> impl IntoElement {
        let draft = signal(FullSettingsState::default());
        let preview = signal(72);
        let saves = signal(0);
        view()
            .w_full()
            .child(appearance_settings_view(
                signal(FrostTheme::Paper),
                preview,
                signal(false),
                signal(crate::state::RuntimeSnapshot::default()),
                true,
                draft,
                signal(false),
                Rc::new(|_| {}),
                Rc::new(move |saved| {
                    assert_eq!(saved.glass_opacity, preview.get_untracked());
                    assert_eq!(saved, draft.get_untracked());
                    saves.update(|n| *n += 1);
                }),
            ))
            .child(text(move || {
                use crate::ui::surface_effects::{Platform, SurfaceEffectPolicy};
                let alpha = SurfaceEffectPolicy {
                    platform: Platform::Mac((26, 0)),
                    dark: false,
                    glass_opacity: preview.get(),
                    reduce_transparency: false,
                    deterministic_capture: false,
                }
                .alpha();
                format!("alpha={alpha:.3}")
            }))
            .child(text(move || {
                format!("preview={} saves={}", preview.get(), saves.get())
            }))
    }

    fn pointer(app: &mut Headless, label: &str, phase: TouchPhase, x: f32, y: f32) {
        let nodes = app.screen().layout_nodes();
        let node = |id: NodeId| nodes.iter().find(|n| n.id == id).unwrap();
        let thumb = app.screen().id(&format!("label:{label}")).unwrap();
        let track = node(node(thumb).parent).parent;
        let bounds = node(track).bounds;
        assert_eq!(bounds.size, Size::new(px(148.), px(26.)));
        let location = point(px(x), px(y));
        thread_local! {static CLOCK: std::cell::Cell<f64> = const { std::cell::Cell::new(0.) };}
        let payload = EventPayload::Touch(Box::new(TouchEvent {
            phase,
            timestamp: CLOCK.with(|t| {
                t.set(t.get() + 16.);
                t.get()
            }),
            modifiers: Default::default(),
            activated: None,
            points: vec![TouchPoint {
                id: 1,
                target: track,
                path: if phase == TouchPhase::Start {
                    vec![track]
                } else {
                    Vec::new()
                },
                page: bounds.origin + location,
                location,
                changed: true,
                pointer_type: PointerType::Mouse,
                pressure: 0.5,
                tilt_x: 0.,
                tilt_y: 0.,
                coalesced: Vec::new(),
                eraser: false,
                barrel: false,
            }],
        }));
        app.engine()
            .control()
            .dispatch_event(ROOT_ID, EventKind::Touch, payload);
    }

    #[test]
    fn appearance_sliders_track_drag_cancel_and_steps() {
        use TouchPhase::*;
        let mut config =
            nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<AppearanceHarness>());
        config.viewport = Size::new(px(620.), px(960.));
        config.environment.os = nsh_core::platform::Os::Linux;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("text:preview=72 saves=0").unwrap();
        for (label, values) in [
            ("玻璃通透度", ["40%", "70%", "100%"]),
            ("正文字号", ["12pt", "15pt", "18pt"]),
            ("代码字号", ["11pt", "14pt", "16pt"]),
        ] {
            for (x, expected) in [0., 74., 148.].into_iter().zip(values) {
                pointer(&mut app, label, Start, x, 13.);
                pointer(&mut app, label, End, x, 13.);
                app.wait_for(&format!("text:{expected}")).unwrap();
            }
        }
        app.wait_for("text:preview=100 saves=9").unwrap();
        app.wait_for("text:alpha=0.000").unwrap();
        pointer(&mut app, "玻璃通透度", Start, 0., 13.);
        app.wait_for("text:preview=40 saves=9").unwrap();
        app.wait_for("text:alpha=0.850").unwrap();
        pointer(&mut app, "玻璃通透度", Move, 74., 45.);
        app.wait_for("text:preview=70 saves=9").unwrap();
        app.wait_for("text:alpha=0.213").unwrap();
        pointer(&mut app, "玻璃通透度", Move, 170., 45.);
        app.wait_for("text:preview=100 saves=9").unwrap();
        app.wait_for("text:alpha=0.000").unwrap();
        pointer(&mut app, "玻璃通透度", Cancel, 170., 45.);
        app.wait_for("text:preview=100 saves=10").unwrap();
        app.press("label:玻璃通透度 -").unwrap();
        app.wait_for("text:preview=99 saves=11").unwrap();
        app.press("label:玻璃通透度 +").unwrap();
        app.wait_for("text:preview=100 saves=12").unwrap();
        app.drag_and_hold(
            "label:玻璃通透度",
            point(px(-74.), px(30.)),
            Default::default(),
        )
        .unwrap();
        app.wait_for("text:preview=70 saves=12").unwrap();
        app.drop_held().unwrap();
        app.wait_for("text:preview=70 saves=13").unwrap();
        for _ in 0..6 {
            app.press_key("tab").unwrap();
        }
        for (key, expected, count) in [
            ("home", 40, 14),
            ("right", 41, 15),
            ("end", 100, 16),
            ("left", 99, 17),
        ] {
            app.press_key(key).unwrap();
            app.wait_for(&format!("text:preview={expected} saves={count}"))
                .unwrap();
        }
    }
}
