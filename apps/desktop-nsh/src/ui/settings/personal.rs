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
            frost_slider, frost_switch_on_change, neutral_badge, recessed_input, secondary_button,
            segmented_glass_on_change, settings_row, settings_section_card,
        },
        icons::{PeerIconName, peer_icon},
        theme::{
            CURVE, FONT_SIZE_BODY, FONT_SIZE_DISPLAY, FONT_SIZE_META, FrostTheme, RADIUS_CONTROL,
            RADIUS_ROW,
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
    locale_cb: Rc<dyn Fn(String)>,
    on_save: Rc<dyn Fn(FullSettingsState)>,
    on_open_archive: Rc<dyn Fn()>,
    on_open_onboarding: Rc<dyn Fn()>,
) -> View {
    let cur = draft.get_untracked();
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
    effect(move || {
        draft.with(|state| {
            lang_sig.set(if state.locale.to_ascii_lowercase().starts_with("en") {
                1usize
            } else {
                0usize
            });
            reply_sig.set(match state.reply_language.as_str() {
                "zh-CN" => 1usize,
                "en" => 2usize,
                _ => 0usize,
            });
        });
    });

    let save_cb = Rc::clone(&on_save);
    let archive_cb = Rc::clone(&on_open_archive);
    let onboarding_cb = Rc::clone(&on_open_onboarding);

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
                            .text_color(move || theme.get().palette().graphite_base),
                    )
                    .child(
                        text(if zh {
                            "界面语言、默认工作树偏好与历史归档入口。"
                        } else {
                            "Interface language, default worktree preferences, and history archive."
                        })
                        .text_size(px(FONT_SIZE_META))
                        .text_color(move || theme.get().palette().graphite_soft),
                    ),
            ),
        )
        // Language card
        .child(
            settings_section_card(
                theme,
                if zh {
                    "语言与表达"
                } else {
                    "Language & Reply"
                },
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
                if zh {
                    "界面语言"
                } else {
                    "Interface language"
                },
                Some(
                    if zh {
                        "决定设置中心、侧边栏与工作现场显示语言"
                    } else {
                        "Controls UI chrome, sidebar, and work panel copy"
                    }
                    .to_owned(),
                ),
                crate::ui::native_menu::picker(
                    theme,
                    lang_sig,
                    vec![(0usize, "中文".to_owned()), (1usize, "English".to_owned())],
                    Rc::new(move |idx| {
                        let code = if idx == 1 {
                            "en-US".to_owned()
                        } else {
                            "zh-CN".to_owned()
                        };
                        locale_cb(code);
                    }),
                ),
            ))
            .child(settings_row(
                theme,
                if zh {
                    "默认回复语言"
                } else {
                    "Default reply language"
                },
                Some(
                    if zh {
                        "跟随提问语言或固定以中文/英文回复"
                    } else {
                        "Follow prompt language or pin Chinese/English"
                    }
                    .to_owned(),
                ),
                crate::ui::native_menu::picker(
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
                        draft.update(|d| {
                            d.modified.insert("replyLanguage".into());
                            d.reply_language = val.to_owned();
                        });
                        save_cb(draft.get_untracked());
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
                            "设置新工作树的起点和分支命名规则。"
                        } else {
                            "Set the starting branch and naming convention for new worktrees."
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
                if zh {
                    "默认基线分支"
                } else {
                    "Default base ref"
                },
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
                    if zh {
                        "默认基线分支"
                    } else {
                        "Default base ref"
                    },
                    move |v| {
                        draft.update(|d| {
                            d.modified.insert("git.defaultWorktreeBase".into());
                            d.default_worktree_base = v.to_owned();
                        });
                        dirty.set(true);
                    },
                )),
            ))
            .child(settings_row(
                theme,
                if zh {
                    "分支名前缀"
                } else {
                    "Branch prefix"
                },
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
                    if zh {
                        "分支名前缀"
                    } else {
                        "Branch prefix"
                    },
                    move |v| {
                        draft.update(|d| {
                            d.modified.insert("git.branchPrefix".into());
                            d.git_branch_prefix = v.to_owned();
                        });
                        dirty.set(true);
                    },
                )),
            )),
        )
        // Archive & history entry card
        .child(
            settings_section_card(
                theme,
                if zh {
                    "已归档任务书"
                } else {
                    "Archive & History"
                },
                Some(
                    if zh {
                        "在工作现场查看已归档任务书。"
                    } else {
                        "Review settled matters, archived conversations, and evidence trails."
                    }
                    .to_owned(),
                ),
            )
            .child(settings_row(
                theme,
                if zh {
                    "查看已归档任务书"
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
            ))
            .child(settings_row(
                theme,
                if zh {
                    "快速接入向导"
                } else {
                    "Quick setup wizard"
                },
                Some(
                    if zh {
                        "重新打开初次引导页，集中接入执行引擎、常用项目与手机扫码"
                    } else {
                        "Reopen the setup wizard to connect engines, projects, and mobile pairing"
                    }
                    .to_owned(),
                ),
                secondary_button(
                    theme,
                    if zh {
                        "打开引导向导"
                    } else {
                        "Open setup wizard"
                    },
                    Some(PeerIconName::Bolt),
                    move || onboarding_cb(),
                )
                .test_id("settings-open-onboarding-general"),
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
    _snapshot: Signal<crate::state::RuntimeSnapshot>,
    zh: bool,
    draft: Signal<FullSettingsState>,
    _dirty: Signal<bool>,
    on_set_theme: Rc<dyn Fn(SettingsAppearanceMode)>,
    on_save: Rc<dyn Fn(FullSettingsState)>,
) -> View {
    let cur = draft.get_untracked();

    let mode_sig = signal(match cur.appearance_mode {
        SettingsAppearanceMode::Light => 0usize,
        SettingsAppearanceMode::Dark => 1usize,
        SettingsAppearanceMode::System => 2usize,
    });
    let glass_sig = signal(i32::from(cur.glass_opacity));
    let chat = use_context::<crate::ui::conversation::markdown::ChatSizes>();
    let body_sig = signal(cur.body_font_size);
    let code_sig = signal(cur.code_font_size);
    effect(move || {
        let state = draft.get();
        mode_sig.set(match state.appearance_mode {
            SettingsAppearanceMode::Light => 0,
            SettingsAppearanceMode::Dark => 1,
            SettingsAppearanceMode::System => 2,
        });
        glass_sig.set(i32::from(state.glass_opacity));
        body_sig.set(state.body_font_size);
        code_sig.set(state.code_font_size);
    });
    let save_sliders: Rc<dyn Fn()> = {
        let save = on_save.clone();
        Rc::new(move || save(draft.get_untracked()))
    };

    let diff_sig = signal(match cur.diff_style {
        AppearanceDiffStyle::Unified => 0usize,
        AppearanceDiffStyle::Split => 1usize,
    });

    let style = signal(cur.chat_ambient_style);
    let flow = signal(cur.chat_ambient_flow);
    effect(move || {
        draft.with(|state| {
            diff_sig.set(match state.diff_style {
                AppearanceDiffStyle::Unified => 0,
                AppearanceDiffStyle::Split => 1,
            });
            style.set(state.chat_ambient_style);
            flow.set(state.chat_ambient_flow);
        })
    });
    let ambient = use_context::<crate::ui::ambient::Ambient>();
    let save = on_save.clone();
    let commit = Rc::new(move || {
        let pair = (style.get_untracked(), flow.get_untracked());
        draft.update(|d| {
            if d.chat_ambient_style != pair.0 {
                d.modified.insert("appearance.chatAmbientStyle".into());
            }
            if d.chat_ambient_flow != pair.1 {
                d.modified.insert("appearance.chatAmbientFlow".into());
            }
            d.chat_ambient_style = pair.0;
            d.chat_ambient_flow = pair.1;
        });
        if let Some(a) = ambient {
            a.prefs.set(pair);
        }
        save(draft.get_untracked());
    });
    let save_style = commit.clone();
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
                                .text_color(move || theme.get().palette().graphite_base),
                        )
                        .child(
                            text(if zh {
                                "调整主题、字号和代码对比方式。"
                            } else {
                                "Paper / Obsidian matte surfaces, neutral sliders, and diff layout."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(move || theme.get().palette().graphite_soft),
                        ),
                ),
        )
        .child(
            settings_section_card(
                theme,
                if zh { "主题模式" } else { "Color Mode" },
                Some(
                    if zh {
                        "选择浅色、深色或随系统自动切换界面外观。"
                    } else {
                        "Choose light, dark or follow your system appearance."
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
                segmented_glass_on_change(
                    theme,
                    mode_sig,
                    vec![
                        (0usize, if zh { "浅色 Paper" } else { "Paper" }.to_owned()),
                        (
                            1usize,
                            if zh { "深色 Obsidian" } else { "Obsidian" }.to_owned(),
                        ),
                        (2usize, if zh { "跟随系统" } else { "System" }.to_owned()),
                    ],
                    Rc::new(move |m| {
                        let api_mode = match m {
                            0 => SettingsAppearanceMode::Light,
                            1 => SettingsAppearanceMode::Dark,
                            _ => SettingsAppearanceMode::System,
                        };
                        batch(|| {
                            draft.update(|d| {
                                d.modified.insert("appearance.mode".into());
                                d.appearance_mode = api_mode;
                            });
                            theme_cb(api_mode);
                            save_cb(draft.get_untracked());
                        });
                    }),
                ),
            )),
        )
        .child(
            settings_section_card(
                theme,
                if zh {
                    "主会话氛围背景"
                } else {
                    "Chat background"
                },
                None,
            )
            .child(segmented_glass_on_change(
                theme,
                style,
                if zh {
                    ["跟随当前机器人", "晴空冰川", "珍珠霜雾", "纯净无背景"]
                } else {
                    ["Follow bot", "Sky", "Frost", "None"]
                }
                .into_iter()
                .enumerate()
                .map(|(i, s)| (i, s.to_owned()))
                .collect(),
                Rc::new(move |i| {
                    style.set(i);
                    save_style();
                }),
            ))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .style_with(move |s| {
                        if style.get() == 3 {
                            s.opacity(0.45)
                                .pointer_events(nsh_core::PointerEvents::None)
                        } else {
                            s
                        }
                    })
                    .child(
                        text(move || match (zh, flow.get()) {
                            (true, true) => "随主题色缓慢流动",
                            (true, false) => "静态柔光",
                            (false, true) => "Ink flow",
                            _ => "Static glow",
                        })
                        .text_color(move || theme.get().palette().graphite_base),
                    )
                    .child(crate::ui::controls::frost_switch_on_change(
                        theme,
                        flow,
                        if zh { "水墨缓流" } else { "Ink flow" },
                        Rc::new(move |v| {
                            if style.get_untracked() != 3 {
                                flow.set(v);
                                commit();
                            }
                        }),
                    )),
            ),
        )
        .child(
            settings_section_card(
                theme,
                if zh {
                    "通透度与字号"
                } else {
                    "Translucency & Type Scale"
                },
                Some(
                    if zh {
                        "调节侧栏通透度与正文、代码字号，拖动即时预览。"
                    } else {
                        "Preview sidebar transparency and text size as you drag."
                    }
                    .to_owned(),
                ),
            )
            .child(frost_slider(
                theme,
                if zh {
                    "玻璃通透度"
                } else {
                    "Glass translucency"
                },
                glass_sig,
                72,
                if zh { "重置" } else { "Reset" },
                40,
                100,
                1,
                "%",
                Rc::new(move |val| {
                    slider_pending.set(true);
                    let val = val.clamp(40, 100) as u8;
                    glass_opacity.set(val);
                    draft.update(|d| {
                        d.modified.insert("appearance.glassOpacity".into());
                        d.glass_opacity = val;
                    });
                }),
                save_sliders.clone(),
            ))
            .child(frost_slider(
                theme,
                if zh { "正文字号" } else { "Body font size" },
                body_sig,
                14,
                if zh { "重置" } else { "Reset" },
                12,
                18,
                1,
                "pt",
                Rc::new(move |val| {
                    draft.update(|d| {
                        d.modified.insert("appearance.bodyFontSize".into());
                        d.body_font_size = val;
                    });
                    if let Some(s) = chat {
                        s.0.update(|p| p.0 = val)
                    }
                    slider_pending.set(true);
                }),
                save_sliders.clone(),
            ))
            .child(frost_slider(
                theme,
                if zh { "代码字号" } else { "Code font size" },
                code_sig,
                13,
                if zh { "重置" } else { "Reset" },
                11,
                16,
                1,
                "pt",
                Rc::new(move |val| {
                    draft.update(|d| {
                        d.modified.insert("appearance.codeFontSize".into());
                        d.code_font_size = val;
                    });
                    if let Some(s) = chat {
                        s.0.update(|p| p.1 = val)
                    }
                    slider_pending.set(true);
                }),
                save_sliders.clone(),
            )),
        )
        .child(
            settings_section_card(
                theme,
                if zh {
                    "代码差异风格"
                } else {
                    "Diff Style"
                },
                Some(
                    if zh {
                        "选择查看代码改动时的默认布局。"
                    } else {
                        "Default layout for Workbench and Matter diff views."
                    }
                    .to_owned(),
                ),
            )
            .child(settings_row(
                theme,
                if zh {
                    "默认差异视图"
                } else {
                    "Default diff layout"
                },
                None,
                segmented_glass_on_change(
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
                        draft.update(|d| {
                            d.modified.insert("appearance.diffStyle".into());
                            d.diff_style = style;
                        });
                        on_save(draft.get_untracked());
                    }),
                ),
            ))
            .child(dynamic(move || {
                let size = code_sig.get() as f32;
                let body_size = body_sig.get() as f32;
                let split = diff_sig.get() == 1;
                nsh_core::element::untracked(|| {
                    let line = move |added: bool| {
                        let code = if added {
                            "12  +  let ready = true;"
                        } else {
                            "12  -  let ready = false;"
                        };
                        view()
                            .flex_grow(1.)
                            .min_w_0()
                            .px(px(12.))
                            .py(px(7.))
                            .bg(move || {
                                let pal = theme.get().palette();
                                if added {
                                    pal.state_success_soft
                                } else {
                                    pal.state_danger_soft
                                }
                            })
                            .child(
                                text(code)
                                    .font_family(crate::ui::theme::FONT_STACK_MONO)
                                    .text_size(px(size))
                                    .text_color(move || {
                                        let pal = theme.get().palette();
                                        if added {
                                            pal.state_success
                                        } else {
                                            pal.state_danger
                                        }
                                    }),
                            )
                    };
                    view()
                        .rounded(px(RADIUS_ROW))
                        .overflow_hidden()
                        .bg(move || theme.get().palette().paper_sunken)
                        .flex_col()
                        .child(
                            text(if zh {
                                "示例 · 代码变更"
                            } else {
                                "Example · Code changes"
                            })
                            .px(px(12.))
                            .py(px(7.))
                            .text_size(px(body_size))
                            .text_color(move || theme.get().palette().graphite_base),
                        )
                        .child(
                            view()
                                .w_full()
                                .when(split, |r| r.flex_row())
                                .when(!split, |r| r.flex_col())
                                .items_stretch()
                                .child(line(false))
                                .child(line(true)),
                        )
                })
            })),
        )
}

fn global_memory(theme: Signal<FrostTheme>, zh: bool) -> View {
    use crate::state::AppCommand;
    use crate::ui::shell_wave4::{SettingsDispatch, SurfaceState};
    let Some(s) = use_context::<SurfaceState>() else {
        return view();
    };
    let Some(send) = use_context::<SettingsDispatch>() else {
        return view();
    };
    let Some(id) = s.0.with_untracked(|s| {
        s.bots
            .iter()
            .find(|b| b.is_global())
            .map(|b| b.workspace_id.clone())
    }) else {
        return view();
    };
    let Some(mem) = s.0.with(|s| s.bot_memories.get(&id).cloned()) else {
        return view().child(secondary_button(
            theme,
            if zh {
                "读取全局记忆"
            } else {
                "Load global memory"
            },
            None,
            move || (send.0)(AppCommand::LoadBotMemory(id.clone())),
        ));
    };
    let ws = id.clone();
    let mut card =
        settings_section_card(theme, if zh { "全局记忆" } else { "Global memory" }, None).child(
            settings_row(
                theme,
                if zh {
                    "允许使用全局记忆"
                } else {
                    "Use global memory"
                },
                None,
                frost_switch_on_change(
                    theme,
                    signal(mem.global_memory_enabled),
                    if zh { "启用" } else { "Enable" },
                    Rc::new(move |enabled| {
                        (send.0)(AppCommand::SetBotMemorySwitches {
                            workspace_id: ws.clone(),
                            global_enabled: enabled,
                            project_enabled: mem.project_memory_enabled,
                        })
                    }),
                ),
            ),
        );
    if mem.items.is_empty() {
        card = card.child(
            text(if zh {
                "暂无可见记忆"
            } else {
                "No visible memories"
            })
            .text_size(px(FONT_SIZE_META))
            .text_color(move || theme.get().palette().graphite_soft),
        )
    }
    for entry in mem.items {
        card = card.child(settings_row(
            theme,
            entry.excerpt,
            Some(entry.source_file),
            crate::ui::controls::confirm_removal(
                theme,
                zh,
                false,
                AppCommand::ForgetMemory(id.clone(), entry.id),
            ),
        ))
    }
    card
}
/// Section 3: `instructions` (ADR 148 global instructions + Markdown memory directory & switches).
pub fn instructions_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    draft: Signal<FullSettingsState>,
    dirty: Signal<bool>,
    on_save: Rc<dyn Fn(FullSettingsState)>,
) -> View {
    let cur = draft.get_untracked();
    let auto_org_sig = signal(cur.memory_auto_organize);
    let pref_learn_sig = signal(cur.memory_preference_learning);
    effect(move || {
        draft.with(|state| {
            auto_org_sig.set(state.memory_auto_organize);
            pref_learn_sig.set(state.memory_preference_learning);
        });
    });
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
                            text(if zh {
                                "个性化与记忆"
                            } else {
                                "Personalization & Memory"
                            })
                            .text_size(px(FONT_SIZE_DISPLAY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move||theme.get().palette().graphite_base),
                        )
                        .child(
                            text(if zh {
                                "全局工作指示、本地 Markdown 记忆目录与自动整理策略。"
                            } else {
                                "Global instructions, local Markdown memory directory, and auto-curation."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(move||theme.get().palette().graphite_soft),
                        ),
                ),
        )
        .child(
            settings_section_card(
                theme,
                if zh { "全局工作指示" } else { "Global Instructions" },
                Some(
                    if zh {
                        "这些指示适用于所有机器人，与长期授权规则分开保存。"
                    } else {
                        "These instructions apply to all bots."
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
                    .bg(move||theme.get().palette().control_fill)
                    .text_size(px(FONT_SIZE_BODY))
                    .text_color(move||theme.get().palette().graphite_base)
                    .placeholder(if zh {
                        "输入你希望所有机器人长期遵守的沟通偏好、工程规范与输出标准…"
                    } else {
                        "Describe coding standards, communication style, and working preferences…"
                    })
                    .placeholder_color(move||theme.get().palette().graphite_mute)
                    .caret_color(move||theme.get().palette().graphite_base)
                    .focus_visible(move |s| s.bg(move || theme.get().palette().control_hover))
                    .value(move || draft.with(|d| d.system_instructions.clone()))
                    .on_change(move |v: &str| {
                        draft.update(|d| {d.modified.insert("systemInstructions".into());d.system_instructions = v.to_owned();});
                        dirty.set(true);
                    })
                    .label(if zh { "全局指示" } else { "Global instructions" }),
            ),
        )
        .child(dynamic(move||global_memory(theme,zh)))
        .child(
            settings_section_card(
                theme,
                if zh {
                    "记忆与自动整理"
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
                        draft.update(|d| {d.modified.insert("autoCurate".into());d.memory_auto_organize = next;});
                        save_cb(draft.get_untracked());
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
                            d.modified.insert("learn".into());d.memory_preference_learning = next;
                        });
                        on_save(draft.get_untracked());
                    }),
                ),
            )),
        )
}

/// Section 4: `shortcuts` (Click-to-record binding with explicit `recording_shortcut` suspension,
/// conflict warning, and Restore Defaults).
#[allow(clippy::too_many_arguments)]
pub(super) fn key_names(accel: &str, mac: bool) -> Vec<String> {
    accel
        .split('+')
        .map(|key| match (key, mac) {
            ("CmdOrCtrl" | "CommandOrControl" | "Command" | "Cmd" | "Meta", true) => "⌘".into(),
            ("CmdOrCtrl" | "CommandOrControl" | "Control" | "Ctrl", false) => "Ctrl".into(),
            ("Ctrl" | "Control", true) => "⌃".into(),
            ("Shift", true) => "⇧".into(),
            ("Alt" | "Option", true) => "⌥".into(),
            ("Option", false) => "Alt".into(),
            ("Comma", _) => ",".into(),
            ("Period", _) => ".".into(),
            (k, _) if k.len() == 1 => k.to_uppercase(),
            _ => key.to_owned(),
        })
        .collect()
}

/// Converts a Peer canonical accelerator (`CmdOrCtrl+Shift+L`, `CmdOrCtrl+,`) into
/// the platform NSH keymap string consumed by `nsh_base::shortcut_input` (`cmd+shift+l` / `ctrl+shift+l`).
pub(crate) fn peer_accel_to_nsh_keystroke(accel: &str, mac: bool) -> String {
    accel
        .split('+')
        .filter_map(|raw| {
            let t = raw.trim();
            if t.is_empty() {
                return None;
            }
            Some(match t.to_ascii_lowercase().as_str() {
                "cmdorctrl" | "commandorcontrol" | "mod" => {
                    if mac { "cmd" } else { "ctrl" }.to_owned()
                }
                "command" | "cmd" | "meta" | "super" => "cmd".to_owned(),
                "control" | "ctrl" => "ctrl".to_owned(),
                "option" | "opt" | "alt" => "alt".to_owned(),
                "shift" => "shift".to_owned(),
                "comma" => ",".to_owned(),
                "period" => ".".to_owned(),
                other => other.to_owned(),
            })
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// Converts an `nsh_base::shortcut_input` recorded keystroke (`cmd+shift+l`, `ctrl+,`)
/// back into Peer's cross-platform canonical accelerator (`CmdOrCtrl+Shift+L`, `CmdOrCtrl+,`).
/// Returns `None` when cleared (`""`) or lacking a non-modifier trigger key.
pub(crate) fn nsh_keystroke_to_peer_accel(stroke: &str) -> Option<String> {
    let trimmed = stroke.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut has_primary = false;
    let mut has_alt = false;
    let mut has_shift = false;
    let mut trigger: Option<String> = None;

    for raw in trimmed.split('+') {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }
        match token.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" | "ctrl" | "control" => has_primary = true,
            "alt" | "option" | "opt" => has_alt = true,
            "shift" => has_shift = true,
            other => {
                let normalized = if other.len() == 1 {
                    other.to_ascii_uppercase()
                } else {
                    match other {
                        "comma" => ",".to_owned(),
                        "period" => ".".to_owned(),
                        "space" => "Space".to_owned(),
                        "enter" => "Enter".to_owned(),
                        "up" => "ArrowUp".to_owned(),
                        "down" => "ArrowDown".to_owned(),
                        "left" => "ArrowLeft".to_owned(),
                        "right" => "ArrowRight".to_owned(),
                        k if k.starts_with('f') && k[1..].chars().all(|c| c.is_ascii_digit()) => {
                            k.to_ascii_uppercase()
                        }
                        k => {
                            let mut chars = k.chars();
                            match chars.next() {
                                Some(first) => {
                                    format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
                                }
                                None => String::new(),
                            }
                        }
                    }
                };
                if !normalized.is_empty() {
                    trigger = Some(normalized);
                }
            }
        }
    }

    let key = trigger?;
    let mut parts = Vec::with_capacity(4);
    if has_primary {
        parts.push("CmdOrCtrl".to_owned());
    }
    if has_alt {
        parts.push("Alt".to_owned());
    }
    if has_shift {
        parts.push("Shift".to_owned());
    }
    parts.push(key);
    Some(parts.join("+"))
}

#[test]
fn shortcut_labels_are_native() {
    assert_eq!(key_names("CmdOrCtrl+Shift+n", true), ["⌘", "⇧", "N"]);
    assert_eq!(
        key_names("CmdOrCtrl+Shift+n", false),
        ["Ctrl", "Shift", "N"]
    );
    assert_eq!(
        peer_accel_to_nsh_keystroke("CmdOrCtrl+Shift+L", true),
        "cmd+shift+l"
    );
    assert_eq!(peer_accel_to_nsh_keystroke("CmdOrCtrl+,", false), "ctrl+,");
    assert_eq!(
        nsh_keystroke_to_peer_accel("cmd+shift+l").as_deref(),
        Some("CmdOrCtrl+Shift+L")
    );
    assert_eq!(
        nsh_keystroke_to_peer_accel("ctrl+,").as_deref(),
        Some("CmdOrCtrl+,")
    );
    assert_eq!(nsh_keystroke_to_peer_accel(""), None);
}

pub fn shortcuts_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    draft: Signal<FullSettingsState>,
    _dirty: Signal<bool>,
    recording_shortcut: Signal<bool>,
    on_save: Rc<dyn Fn(FullSettingsState)>,
) -> View {
    let recording_id = signal(Option::<String>::None);
    let conflict_notice = signal(Option::<String>::None);
    let save_cb = Rc::clone(&on_save);
    let is_mac = cfg!(target_os = "macos");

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
                            text(if zh { "快捷键" } else { "Keyboard Shortcuts" })
                                .text_size(px(FONT_SIZE_DISPLAY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || theme.get().palette().graphite_base),
                        )
                        .child(
                            text(if zh {
                                "点击右侧键帽后直接按下新组合键即可修改，按 Esc 取消。"
                            } else {
                                "Click the keys and press a new shortcut. Press Esc to cancel."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(move || theme.get().palette().graphite_soft),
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
                                draft.update(|d| {let defaults=default_shortcut_bindings();for key in &defaults{if !d.shortcuts.contains(key){d.modified.insert(key.id.clone());}}d.shortcuts=defaults;});
                                recording_id.set(None);
                                recording_shortcut.set(false);
                                conflict_notice.set(None);
                                on_save(draft.get_untracked());
                            },
                        )),
                ),
        )
        .child(dynamic(move || {
            let Some(msg) = conflict_notice.get() else {
                return view();
            };
            nsh_core::element::untracked(|| {
                view()
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(move || theme.get().palette().state_warn_soft)
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(peer_icon(PeerIconName::Warning, 14.0, move || {
                        theme.get().palette().state_warn
                    }))
                    .child(
                        text(msg)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(move || theme.get().palette().graphite_base),
                    )
            })
        }))
        .child(dynamic(move || {
            let list = draft.with(|d| d.shortcuts.clone());
            nsh_core::element::untracked(|| {
            let mut card = crate::ui::controls::settings_section_card_with_hint(
                theme,
                if zh { "全局与协作快捷键" } else { "Global & Workspace Bindings" },
                Some(move || -> SharedString {
                    if recording_id.get().is_some() {
                        if zh {
                            "请按下新组合键，按 Esc 取消。"
                        } else {
                            "Press a new shortcut or Esc to cancel."
                        }
                    } else if zh {
                        "所有快捷键在桌面端跨页面即时生效，修改冲突将自动拦截提示。"
                    } else {
                        "All shortcuts apply across the desktop shell with automatic conflict checks."
                    }
                    .into()
                }),
            );

            for sc in list {
                let sid_focus = sc.id.clone();
                let sid_blur = sc.id.clone();
                let sid_change = sc.id.clone();
                let save_row = Rc::clone(&save_cb);
                let title = if zh { sc.label_zh } else { sc.label_en };
                let nsh_value = peer_accel_to_nsh_keystroke(&sc.accelerator, is_mac);
                let placeholder = if zh {
                    "请按下组合键…"
                } else {
                    "Press keys…"
                };

                // Native `nsh_base::shortcut_input` (`#6972`): owns `KeyCapture::All`,
                // `suspend_shortcuts()`, physical key code resolution, and native platform glyphs.
                let recorder = nsh_base::shortcut_input()
                    .value(Some(nsh_value.into()))
                    .placeholder(Some(placeholder.into()))
                    .accessibility_label(Some(title.clone().into()))
                    .on_focus(move || {
                        conflict_notice.set(None);
                        recording_id.set(Some(sid_focus.clone()));
                        recording_shortcut.set(true);
                    })
                    .on_blur(move || {
                        if recording_id.get_untracked().as_deref() == Some(sid_blur.as_str()) {
                            recording_id.set(None);
                            recording_shortcut.set(false);
                        }
                    })
                    .on_change(move |recorded: &SharedString| {
                        let Some(accel) = nsh_keystroke_to_peer_accel(recorded.as_str()) else {
                            return;
                        };
                        let conflict = draft.with_untracked(|d| {
                            find_shortcut_conflict(&d.shortcuts, &sid_change, &accel)
                        });
                        if let Some(other) = conflict {
                            let display = key_names(&accel, is_mac).join(" ");
                            conflict_notice.set(Some(if zh {
                                format!("快捷键 {display} 与「{other}」冲突，请换一个组合键。")
                            } else {
                                format!("Shortcut {display} conflicts with '{other}'.")
                            }));
                        } else {
                            draft.update(|d| {
                                if let Some(item) =
                                    d.shortcuts.iter_mut().find(|s| s.id == sid_change)
                                {
                                    d.modified.insert(item.id.clone());item.accelerator = accel.clone();
                                }
                            });
                            save_row(draft.get_untracked());
                            conflict_notice.set(None);
                        }
                        recording_id.set(None);
                        recording_shortcut.set(false);
                    })
                    .h(px(28.0))
                    .min_w(px(74.0))
                    .px(px(10.0))
                    .rounded(px(crate::ui::theme::RADIUS_SM))
                    .border_curve(CURVE)
                    .border_1() // physical keycap edge cue (R12 allowlisted)
                    .border_color(move || theme.get().palette().hairline)
                    .bg(move || {
                        let t = theme.get();
                        if t.is_dark() {
                            t.palette().control_fill
                        } else {
                            t.palette().paper_raised
                        }
                    })
                    .hover(move |s| s.bg(move || theme.get().palette().control_hover))
                    .focus(move |s| {
                        s.bg(move || theme.get().palette().control_active)
                            .outline(px(2.0))
                            .outline_offset(px(1.0))
                            .outline_color(move || theme.get().palette().focus_ring)
                    })
                    .style_with(move |s| {
                        s.shadow(crate::ui::theme::segment_active_shadow(theme.get()))
                    })
                    .items_center()
                    .justify_center()
                    .text_size(px(FONT_SIZE_BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme.get().palette().graphite_base);

                card = card.child(settings_row(
                    theme,
                    title,
                    Some(if zh {
                        format!("默认：{}", key_names(&sc.default_accelerator, is_mac).join(" "))
                    } else {
                        format!("Default: {}", key_names(&sc.default_accelerator, is_mac).join(" "))
                    }),
                    view().child(recorder),
                ));
            }
            card
            })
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
        let sizes = crate::ui::conversation::markdown::ChatSizes(signal((14, 13)));
        provide_context(sizes);
        view()
            .child(text(move || {
                format!("chat={}/{}", sizes.body(), sizes.code())
            }))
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
        app.wait_for("text:chat=18/16").unwrap();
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
        // Four ambient choices and the flow switch precede the slider.
        for _ in 0..10 {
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

    #[component]
    fn ShortcutsHarness() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let draft = signal(FullSettingsState {
            shortcuts: default_shortcut_bindings(),
            ..FullSettingsState::default()
        });
        let recording = signal(false);
        view()
            .flex_col()
            .child(text(move || format!("recording={}", recording.get())))
            .child(shortcuts_settings_view(
                theme,
                true,
                draft,
                signal(false),
                recording,
                Rc::new(|_| {}),
            ))
    }

    #[test]
    fn shortcuts_settings_mounts_native_shortcut_input_controls() {
        let mut cfg =
            nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<ShortcutsHarness>());
        cfg.viewport = Size::new(px(720.0), px(680.0));
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.os_version = (26, 0);
        let mut app = Headless::start(cfg).unwrap();
        app.wait_for("text:快捷键").unwrap();
        app.wait_for("text:recording=false").unwrap();
        app.wait_for("text:恢复默认").unwrap();
    }
}
