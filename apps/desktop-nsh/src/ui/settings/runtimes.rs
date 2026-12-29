//! Settings Center `runtimes` panel (`RuntimeEngines.tsx` + `RuntimeEngineDetail.tsx` 1:1):
//! - Exact `276pt` left master list (`SETTINGS_MASTER_WIDTH`) where versions and status
//!   pills stay single-line (`whitespace_nowrap`) and never wrap;
//! - Right 100% full-width detail pane with:
//!   - Restrained top-right action bar: strictly `1 primary button + ··· borderless overflow menu`;
//!   - 3-column full-width summary grid + full-width guidance banner card;
//!   - Borderless segmented detail tabs (`总览与模型` / `权限与目录` / `协议与诊断`);
//!   - Inline `AddRuntimeWizard` for managed installation & custom ACP registration;
//!   - Idle process pool release (`runtime.pool.release`).

#![forbid(unsafe_code)]

use std::rc::Rc;
mod catalog;
mod recovery;

use nsh_core::{
    element::{View, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{RuntimeDirectoryEntry, RuntimeDirectoryState},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        controls::{
            OverflowMenuAction, neutral_badge, primary_button, raised_section_card, recessed_input,
            secondary_button, segmented_control, settings_row, settings_section_card,
            stat_summary_cell, status_dot,
        },
        icons::{PeerIconName, executor_brand_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_DISPLAY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE,
            FrostTheme, RADIUS_CHIP, RADIUS_INSET, RADIUS_PILL, RADIUS_ROW, SETTINGS_MASTER_WIDTH,
            StatusTone,
        },
    },
};

/// Callback bundle for the Execution Engines (`runtimes`) settings section.
#[derive(Clone)]
pub struct RuntimesCallbacks {
    pub on_set_default: Rc<dyn Fn(String)>,
    pub on_probe: Rc<dyn Fn(String)>,
    pub on_install_managed: Rc<dyn Fn(String, Option<String>, u64)>,
    pub on_release_pool: Rc<dyn Fn()>,
    pub on_open_providers: Rc<dyn Fn()>,
    pub on_open_onboarding: Rc<dyn Fn()>,
}

/// Renders the exact `276pt` master list + 100% full-width detail Execution Engines page.
#[allow(clippy::too_many_arguments)]
pub fn runtimes_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    directory: RuntimeDirectoryState,
    provider_model_count: usize,
    airspace: OverlayAirspaceCoordinator,
    defaults: View,
    callbacks: RuntimesCallbacks,
) -> View {
    if directory.entries.is_empty() {
        let retry = callbacks.on_probe.clone();
        return settings_section_card(
            theme,
            if directory.load_failed {
                "执行引擎信息加载失败"
            } else {
                "正在读取执行引擎…"
            },
            None,
        )
        .child(secondary_button(
            theme,
            if zh { "重试" } else { "Retry" },
            None,
            move || retry(String::new()),
        ));
    }
    let dispatch = use_context::<crate::ui::shell_wave4::SettingsDispatch>();
    use super::session::EngineDraft;
    let EngineDraft {
        selected_id,
        detail_tab,
        catalog_tab,
        catalog_search,
        wizard_open,
        editor,
        custom_name,
        custom_cmd,
        config_dir,
        args,
        ..
    } = use_context::<EngineDraft>().unwrap_or_else(EngineDraft::new);
    if let Some(f) = use_context::<crate::ui::runtime_fields::RuntimeFields>() {
        let login = computed(move || f.live.with(|s| s.install_log.login_target.clone()));
        effect(move || {
            if let Some(id) = login.get()
                && wizard_open.get_untracked()
            {
                selected_id.set(id);
                detail_tab.set(0);
                wizard_open.set(false);
            }
        });
    }
    if selected_id.get_untracked().is_empty() {
        selected_id.set(directory.entries[0].instance_id.clone());
    }

    let entries = directory.entries.clone();
    let pool_idle = directory.idle_pool_processes;
    let pool_active = directory.active_pool_processes;

    let release_cb = Rc::clone(&callbacks.on_release_pool);

    // Left 276pt master column (single-line version & status tags, zero line wrap)
    let mut master_list = view().w_full().flex_col().gap(px(4.0));
    for entry in &entries {
        let eid = entry.instance_id.clone();
        let eid_press = eid.clone();
        let entry_name = entry.display_name.clone();
        let count = if entry.is_builtin {
            entry.models.len().max(provider_model_count)
        } else {
            entry.models.len()
        };
        let checking = entry.probe_state == "probing";
        let version_lbl = if entry.admitted || entry.is_builtin {
            runtime_subtitle(&entry.version_label, count, zh)
        } else if entry.version_label.is_empty() {
            entry.protocol_label.clone()
        } else {
            entry.version_label.clone()
        };
        let status_lbl = entry.status_label.clone();
        let kind = entry.kind.clone();
        let acp_id = entry.acp_product_id.clone();
        let is_default = entry.is_default;
        let tone = entry_tone(entry);

        master_list = master_list.child(dynamic(move || {
            let pal = theme.get().palette();
            let dark = theme.get().is_dark();
            let is_sel = selected_id.get() == eid;
            let press_id = eid_press.clone();

            crate::ui::controls::PeerSelectableRow::new(
                theme,
                crate::ui::controls::RowSurface::Paper,
                entry_name.clone(),
            )
            .selected(is_sel)
            .radius(RADIUS_ROW)
            .on_press(move || {
                wizard_open.set(false);
                editor.set(None);
                selected_id.set(press_id.clone());
            })
            .build()
            .px(px(10.0))
            .py(px(10.0))
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .when(is_sel, |r| r.bg(theme.get().selected_on_card()))
            .child(
                view()
                    .w(px(30.0))
                    .h(px(30.0))
                    .rounded(px(RADIUS_CHIP))
                    .bg(pal.paper_sunken)
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .child(executor_brand_icon(&kind, acp_id.as_deref(), 16.0, dark)),
            )
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        view()
                            .w_full()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                text(entry_name.clone())
                                    .text_size(px(FONT_SIZE_BODY))
                                    .font_weight(if is_sel {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .truncate()
                                    .flex_1()
                                    .text_color(pal.graphite_base),
                            )
                            .when(is_default, |r| {
                                r.child(neutral_badge(theme, if zh { "默认" } else { "Default" }))
                            }),
                    )
                    .child(
                        view()
                            .w_full()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                text(version_lbl.clone())
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .whitespace_nowrap()
                                    .text_color(pal.graphite_fade),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .flex_shrink_0()
                                    .child(if checking {
                                        crate::ui::controls::spinner(12., pal.graphite_soft)
                                    } else {
                                        status_dot(tone, 6., None, pal)
                                    })
                                    .child(
                                        text(status_lbl.clone())
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .whitespace_nowrap()
                                            .text_color(pal.graphite_soft),
                                    ),
                            ),
                    ),
            )
        }));
    }

    let master_column = view()
        .w(px(SETTINGS_MASTER_WIDTH))
        .flex_shrink_0()
        .flex_col()
        .gap(px(12.0))
        .child(
            raised_section_card(theme)
                .w_full()
                .p(px(8.0))
                .flex_col()
                // Leave room for eight two-line entries and the trailing inset
                // before the list starts scrolling at the standard text size.
                .child(scroll().max_h(px(472.0)).child(master_list.pb(px(8.0)))),
        )
        // Idle process pool card
        .child(
            raised_section_card(theme)
                .w_full()
                .p(px(12.0))
                .flex_col()
                .gap(px(8.0))
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text(if zh {
                                "引擎进程池"
                            } else {
                                "Runtime Pool"
                            })
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme.get().palette().graphite_base),
                        )
                        .child(neutral_badge(
                            theme,
                            if zh {
                                format!("活跃 {pool_active} · 空闲 {pool_idle}")
                            } else {
                                format!("{pool_active} active · {pool_idle} idle")
                            },
                        )),
                )
                .child(secondary_button(
                    theme,
                    if zh {
                        "释放空闲进程"
                    } else {
                        "Release idle pool"
                    },
                    Some(PeerIconName::Refresh),
                    move || release_cb(),
                )),
        );

    // Right 100% full-width detail column
    let detail_entries = entries.clone();
    let detail_cbs = callbacks.clone();
    let retry = detail_cbs.on_probe.clone();
    let detail_column = view()
        .bind_opacity(&crate::ui::motion::tab(move || detail_tab.get()))
        .when(directory.load_failed, |v| {
            v.child(settings_row(
                theme,
                "部分引擎信息未能加载",
                None,
                secondary_button(theme, "重试", None, move || retry(String::new())),
            ))
        })
        .flex_1()
        .min_w_0()
        .flex_col()
        .gap(px(18.0))
        .child(catalog::progress(theme, zh))
        .child(dynamic(move || {
            let revision = directory.revision;
            let Some(entry) = detail_entries
                .iter()
                .find(|e| e.instance_id == selected_id.get())
                .or_else(|| detail_entries.first())
            else {
                return view();
            };
            let controls = EngineEditor {
                theme,
                zh,
                wizard_open,
                editor,
                custom_name,
                custom_cmd,
                selected_id,
                config_dir,
                args,
            };
            if wizard_open.get() || editor.get().is_some() {
                return nsh_core::element::untracked(|| {
                    controls.form(&directory, &detail_cbs, dispatch.clone())
                });
            }
            let pal = theme.get().palette();
            let is_dark = theme.get().is_dark();
            let recovery = controls.recovery(&directory, entry, dispatch.clone());
            render_runtime_detail(
                theme,
                zh,
                is_dark,
                entry,
                provider_model_count,
                detail_tab,
                airspace,
                detail_cbs.clone(),
                recovery,
                revision,
                pal,
            )
        }));

    let open_wizard = Rc::clone(&callbacks.on_open_onboarding);
    let header = view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            text(if zh {
                "执行引擎"
            } else {
                "Execution Engines"
            })
            .text_size(px(FONT_SIZE_TITLE))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(move || theme.get().palette().graphite_base),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(defaults)
                .child(
                    secondary_button(
                        theme,
                        if zh {
                            "快速接入向导"
                        } else {
                            "Setup wizard"
                        },
                        Some(PeerIconName::Bolt),
                        move || open_wizard(),
                    )
                    .test_id("settings-open-onboarding-runtimes"),
                )
                .child(
                    secondary_button(
                        theme,
                        if zh { "添加" } else { "Add" },
                        Some(PeerIconName::Plus),
                        move || {
                            editor.set(None);
                            catalog_tab.set(0);
                            catalog_search.set(String::new());
                            wizard_open.set(true);
                        },
                    )
                    .test_id("engine-add"),
                ),
        );
    view().w_full().flex_col().gap(px(18.)).child(header).child(
        view()
            .w_full()
            .flex_row()
            .items_start()
            .gap(px(20.))
            .child(master_column)
            .child(detail_column),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_runtime_detail(
    theme: Signal<FrostTheme>,
    zh: bool,
    dark: bool,
    entry: &RuntimeDirectoryEntry,
    provider_model_count: usize,
    detail_tab: Signal<usize>,

    airspace: OverlayAirspaceCoordinator,
    cbs: RuntimesCallbacks,
    recovery: recovery::Actions,
    revision: u64,
    p: crate::ui::theme::FrostPalette,
) -> View {
    let eid_default = entry.instance_id.clone();
    let eid_probe = entry.instance_id.clone();
    let busy = recovery.installing || recovery.probing;
    let primary_action_btn = if busy {
        crate::ui::controls::busy_button(
            theme,
            match (zh, recovery.installing) {
                (true, true) => "正在安装…",
                (false, true) => "Installing…",
                (true, false) => "正在检测",
                _ => "Checking…",
            },
        )
    } else {
        let probe_cb = Rc::clone(&cbs.on_probe);
        primary_button(
            theme,
            if zh { "重新探测" } else { "Probe engine" },
            Some(PeerIconName::Refresh),
            move || probe_cb(eid_probe.clone()),
        )
        .test_id("probe-current")
    };

    // Restrained header actions: STRICTLY 1 primary button + `···` borderless overflow menu!
    let mut overflow_items = Vec::new();
    if !busy && entry.admitted && !entry.is_default {
        let cb = Rc::clone(&cbs.on_set_default);
        overflow_items.push(OverflowMenuAction {
            key: "set-default".into(),
            label: if zh {
                "设为默认引擎"
            } else {
                "Set as default"
            }
            .into(),
            icon: Some(PeerIconName::Check),
            danger: false,
            on_select: Rc::new(move || cb(eid_default.clone())),
        });
    }
    overflow_items.extend(recovery.menu);

    let header = view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .min_w_0()
                .flex_1()
                .child(
                    view()
                        .w(px(40.0))
                        .h(px(40.0))
                        .rounded(px(RADIUS_INSET))
                        .bg(p.control_fill)
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .child(executor_brand_icon(
                            &entry.kind,
                            entry.acp_product_id.as_deref(),
                            20.0,
                            dark,
                        )),
                )
                .child(
                    view()
                        .flex_col()
                        .min_w_0()
                        .gap(px(3.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    text(entry.display_name.clone())
                                        .text_size(px(FONT_SIZE_DISPLAY))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.graphite_base),
                                )
                                .when(!entry.version_label.trim().is_empty(), |v| {
                                    v.child(neutral_badge(theme, entry.version_label.clone()))
                                }),
                        )
                        .child(
                            view()
                                .self_start()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .child(if recovery.probing {
                                    crate::ui::controls::spinner(12., p.graphite_soft)
                                } else {
                                    status_dot(entry_tone(entry), 6., None, p)
                                })
                                .child(
                                    text(entry.status_label.clone())
                                        .text_size(px(FONT_SIZE_META))
                                        .text_color(p.graphite_soft),
                                ),
                        ),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .flex_shrink_0()
                .child(primary_action_btn)
                .when(!overflow_items.is_empty(), |v| {
                    v.child(crate::ui::native_menu::overflow(
                        theme,
                        airspace,
                        entry.instance_id.clone(),
                        if zh { "更多操作" } else { "More actions" },
                        32.,
                        overflow_items.into_iter().map(Into::into).collect(),
                    ))
                }),
        );

    let tabs_strip = segmented_control(
        theme,
        detail_tab,
        vec![
            (
                0usize,
                if zh {
                    "总览与模型"
                } else {
                    "Overview & models"
                }
                .to_owned(),
            ),
            (
                1usize,
                if zh {
                    "权限与目录"
                } else {
                    "Permissions & paths"
                }
                .to_owned(),
            ),
            (
                2usize,
                if zh {
                    "协议与诊断"
                } else {
                    "Protocol & diagnostics"
                }
                .to_owned(),
            ),
        ],
    );

    let model_summary = if entry.is_builtin {
        if zh {
            format!(
                "已连接 {} 个模型",
                entry.models.len().max(provider_model_count)
            )
        } else {
            format!(
                "{} connected models",
                entry.models.len().max(provider_model_count)
            )
        }
    } else if !entry.admitted {
        match (zh, entry.probe_state.as_str()) {
            (true, "probing") => "正在检测",
            (true, "unconfigured") => "启用后检测",
            (true, "auth_required") => "登录后检测",
            (true, _) => "待检测",
            _ => "Pending check",
        }
        .into()
    } else if !entry.models.is_empty() {
        if zh {
            format!("已探测 {} 个模型", entry.models.len())
        } else {
            format!("{} models probed", entry.models.len())
        }
    } else if zh {
        "由本机引擎自动选择".to_owned()
    } else {
        "Uses local engine default".to_owned()
    };

    let tab_body = match detail_tab.get() {
        1 => settings_section_card(
            theme,
            if zh {
                "可执行路径与配置目录"
            } else {
                "Executable & Directories"
            },
            None,
        )
        .child(settings_row(
            theme,
            if zh { "可执行文件" } else { "Executable" },
            Some(
                entry
                    .binary_path
                    .clone()
                    .map(|path| {
                        if path.replace('\\', "/").contains("/runtimes/managed/") {
                            format!(
                                "{} · {}",
                                path,
                                if zh {
                                    "应用内隔离安装，不修改系统 PATH"
                                } else {
                                    "Isolated installation. System PATH is unchanged."
                                }
                            )
                        } else {
                            path
                        }
                    })
                    .unwrap_or_else(|| {
                        if zh {
                            "未检测到本机路径"
                        } else {
                            "Not detected"
                        }
                        .to_owned()
                    }),
            ),
            view(),
        ))
        .child(settings_row(
            theme,
            if zh {
                "生效配置目录"
            } else {
                "Effective config directory"
            },
            Some(
                entry
                    .effective_config
                    .as_ref()
                    .map(|(path, source)| {
                        let label = match (zh, source.as_str()) {
                            (true, "instance") => "实例设置",
                            (true, "environment") => "环境变量",
                            (true, _) => "本机默认",
                            (false, s) => s,
                        };
                        let account = if entry.kind == "claude_code" {
                            if zh {
                                "仅与设置相同 CLAUDE_CONFIG_DIR 的终端共享，默认终端账号独立"
                            } else {
                                "Shared only with terminals using the same CLAUDE_CONFIG_DIR"
                            }
                        } else if source == "instance" {
                            if zh {
                                "独立配置"
                            } else {
                                "Separate configuration"
                            }
                        } else if zh {
                            "与使用同一配置目录的终端共享"
                        } else {
                            "Shared with terminals using the same directory"
                        };
                        format!("{path} ({label}) · {account}")
                    })
                    .or_else(|| entry.config_dir.clone())
                    .unwrap_or_else(|| {
                        if zh {
                            "未配置".into()
                        } else {
                            "Not configured".into()
                        }
                    }),
            ),
            neutral_badge(
                theme,
                if entry.idle_release_minutes == 0 {
                    if zh {
                        "未配置".into()
                    } else {
                        "Not configured".into()
                    }
                } else if zh {
                    format!("空闲回收 {} 分钟", entry.idle_release_minutes)
                } else {
                    format!("Idle {} min", entry.idle_release_minutes)
                },
            ),
        )),
        2 => settings_section_card(
            theme,
            if zh {
                "协议能力与诊断"
            } else {
                "Protocol & Diagnostics"
            },
            Some(if entry.catalog_unverified {
                if zh {
                    "引擎已报出模型目录，完成登录后即可使用"
                } else {
                    "The engine reported a model catalog. Sign in to use it."
                }
                .to_owned()
            } else {
                entry.status_label.clone()
            }),
        )
        .child(
            text(format!(
                "{} · {}{}",
                entry.protocol_label,
                recovery.diagnostic,
                entry
                    .resolved_path
                    .as_ref()
                    .filter(|path| Some(*path) != entry.binary_path.as_ref())
                    .map(|path| format!("\n{path}"))
                    .unwrap_or_default()
            ))
            .text_size(px(FONT_SIZE_META))
            .text_color(p.graphite_soft),
        )
        .child(settings_row(
            theme,
            if zh {
                "思考力度支持档位"
            } else {
                "Supported reasoning efforts"
            },
            Some(if entry.efforts.is_empty() {
                if zh {
                    "由核心动态探测"
                } else {
                    "Dynamically probed by Core"
                }
                .to_owned()
            } else {
                entry.efforts.join(" · ")
            }),
            neutral_badge(
                theme,
                if entry.admitted {
                    if zh { "已就绪" } else { "Ready" }
                } else {
                    if zh { "未就绪" } else { "Not ready" }
                },
            ),
        )),
        _ => {
            // 3-column full-width summary grid + full-width guidance banner + dynamic model chips
            let stat_grid = view()
                .w_full()
                .flex_row()
                .items_stretch()
                .gap(px(12.0))
                .child(stat_summary_cell(
                    theme,
                    if zh { "接入协议" } else { "Protocol" },
                    protocol_label(entry, zh),
                    Some(
                        match (zh, entry.is_default) {
                            (true, true) => "新建 Bot 默认引擎",
                            (true, false) => "可按 Bot 单独选用",
                            (false, true) => "Default for new Bots",
                            (false, false) => "Selectable per Bot",
                        }
                        .into(),
                    ),
                ))
                .child(stat_summary_cell(
                    theme,
                    if zh { "认证方式" } else { "Authentication" },
                    entry.auth_mode_label.clone(),
                    Some(entry.status_label.clone()),
                ))
                .child(stat_summary_cell(
                    theme,
                    if zh {
                        "可用模型"
                    } else {
                        "Available models"
                    },
                    model_summary,
                    Some(if entry.efforts.is_empty() {
                        if zh { "动态探测" } else { "Dynamic" }.to_owned()
                    } else {
                        format!("{} 档思考力度", entry.efforts.len())
                    }),
                ));

            let stat_grid =
                if zh && entry.acp_product_id.as_deref() == Some("pi") && !entry.admitted {
                    let main = entry.companion_version.as_deref().unwrap_or(
                        if entry
                            .diagnostic
                            .as_deref()
                            .is_some_and(|c| c.contains("missing_companion"))
                        {
                            "未检测到 pi"
                        } else {
                            "待检测"
                        },
                    );
                    view()
                        .w_full()
                        .flex_row()
                        .items_stretch()
                        .gap(px(12.))
                        .child(stat_summary_cell(
                            theme,
                            "ACP 适配器",
                            format!("pi-acp {}", entry.version_label),
                            None,
                        ))
                        .child(stat_summary_cell(
                            theme,
                            "Pi 主程序",
                            main,
                            Some("需要 0.81.0 或更高版本".into()),
                        ))
                        .child(stat_summary_cell(theme, "可用模型", "配置后检测", None))
                } else if zh
                    && entry.acp_product_id.as_deref() == Some("cursor_agent")
                    && !entry.admitted
                {
                    let account = match entry.account_status.as_str() {
                        "authenticated" => "已登录",
                        "auth_required" => "需登录",
                        _ => "暂未确认",
                    };
                    let stage = entry.diagnostic.as_deref().unwrap_or_default();
                    view()
                        .w_full()
                        .flex_row()
                        .items_stretch()
                        .gap(px(12.))
                        .child(stat_summary_cell(
                            theme,
                            "账号状态",
                            account,
                            Some(
                                if entry.status_diagnostic.is_some() {
                                    "状态查询未通过"
                                } else {
                                    "优先使用结构化状态核验"
                                }
                                .into(),
                            ),
                        ))
                        .child(stat_summary_cell(
                            theme,
                            "会话通道",
                            if stage.contains("session_new") {
                                "建会话未通过"
                            } else if stage.contains("initialize") {
                                "初始化未通过"
                            } else {
                                "待核验"
                            },
                            None,
                        ))
                        .child(stat_summary_cell(theme, "可用模型", "连接后检测", None))
                } else {
                    stat_grid
                };
            let open_prov = Rc::clone(&cbs.on_open_providers);
            let guidance_card = if !entry.is_builtin && (!entry.admitted || busy) {
                recovery::guidance(
                    theme,
                    zh,
                    entry,
                    detail_tab,
                    recovery.edit,
                    recovery.guide,
                    recovery.installing,
                    recovery.probing,
                    &cbs,
                    revision,
                )
            } else {
                raised_section_card(theme)
                .w_full()
                .p(px(16.0))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(14.0))
                .child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            text(if entry.is_builtin {
                                "Peer Core"
                            } else if entry.cli_missing {
                                if zh {
                                    "引擎尚未就绪"
                                } else {
                                    "Local CLI executable not found"
                                }
                            } else if entry.probe_state == "connected" {if zh {"登录由引擎管理"}else{"Sign-in is managed by this engine"}}else if entry.probe_state!="ready"{if zh{"请重新检测引擎状态"}else{"Check the engine status again"}}else if zh {
                                "已验证本机登录态"
                            } else {
                                "Engine ready"
                            })
                            .text_size(px(FONT_SIZE_BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base),
                        )
                        .child(
                            text(if entry.is_builtin {
                                if zh {
                                    "在「模型提供商」中添加或管理 Peer Core 使用的模型。"
                                } else {
                                    "Manage Peer Core models in Model Providers."
                                }
                            } else if entry.cli_missing {
                                if zh {
                                    "请检查可执行路径和登录状态，然后重新探测。"
                                } else {
                                    "Click Install above to deploy into the Peer managed directory, or specify a local path."
                                }
                            } else if zh {
                                "在输入框下方切换引擎和模型。"
                            } else {
                                "All models and reasoning effort tiers are dynamically discovered from the local engine."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_soft),
                        ),
                )
                .when(entry.is_builtin, |v| {
                    v.child(secondary_button(
                        theme,
                        if zh { "查看模型提供商" } else { "Model Providers" },
                        Some(PeerIconName::ArrowRight),
                        move || open_prov(),
                    ))
                })
            };

            let mut model_chips = view().w_full().flex_row().flex_wrap().gap(px(8.0));
            for m in &entry.models {
                model_chips = model_chips.child(
                    view()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(RADIUS_PILL))
                        .bg(p.paper_sunken)
                        .child(
                            text(m.clone())
                                .text_size(px(FONT_SIZE_MICRO))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.graphite_base),
                        ),
                );
            }

            let models_card = settings_section_card(
                theme,
                if zh {
                    "可用模型"
                } else {
                    "Dynamically Probed Models"
                },
                Some(
                    if zh {
                        "可在对话输入框中选择模型和思考力度。"
                    } else {
                        "Choose the model and reasoning effort in the composer."
                    }
                    .to_owned(),
                ),
            )
            .child(if entry.models.is_empty() {
                view().child(
                    text(if entry.kind == "acp" && entry.admitted {
                        if zh {
                            "引擎自动选模"
                        } else {
                            "Automatic model selection"
                        }
                    } else if zh {
                        "尚未探测到模型列表，请先安装或点击右上角重新探测。"
                    } else {
                        "No models probed yet. Install or re-probe above."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_mute),
                )
            } else {
                model_chips
            });

            view()
                .w_full()
                .flex_col()
                .gap(px(16.0))
                .child(stat_grid)
                .child(guidance_card)
                .when(entry.admitted && !busy, |v| v.child(models_card))
        }
    };

    view()
        .w_full()
        .flex_col()
        .gap(px(18.0))
        .child(header)
        .children(recovery.confirmation)
        .child(tabs_strip.test_id("engine-tabs"))
        .child(tab_body)
}

fn protocol_label(entry: &RuntimeDirectoryEntry, zh: bool) -> &'static str {
    match (zh, entry.is_builtin, entry.kind.as_str()) {
        (true, true, _) => "内置原生内核",
        (false, true, _) => "Built-in core",
        (true, _, "acp") => "ACP 协议",
        (false, _, "acp") => "ACP",
        (true, _, _) => "CLI 原生接入",
        (false, _, _) => "Native CLI",
    }
}

#[test]
fn protocol_is_local_to_the_selected_engine() {
    let mut entry = RuntimeDirectoryEntry {
        kind: "acp".into(),
        ..Default::default()
    };
    assert_eq!(protocol_label(&entry, true), "ACP 协议");
    entry.is_default = true;
    assert_eq!(protocol_label(&entry, true), "ACP 协议");
    entry.kind = "codex".into();
    assert_eq!(protocol_label(&entry, true), "CLI 原生接入");
    entry.is_builtin = true;
    assert_eq!(protocol_label(&entry, true), "内置原生内核");
}
fn entry_tone(entry: &RuntimeDirectoryEntry) -> StatusTone {
    match entry.probe_state.as_str() {
        "ready" | "connected" if entry.admitted => StatusTone::Success,
        "error" => StatusTone::Error,
        "auth_required" => StatusTone::Warning,
        _ => StatusTone::Idle,
    }
}
#[derive(Clone, Copy)]
struct EngineEditor {
    selected_id: Signal<String>,
    config_dir: Signal<String>,
    args: Signal<String>,
    theme: Signal<FrostTheme>,
    zh: bool,
    wizard_open: Signal<bool>,
    editor: Signal<Option<serde_json::Value>>,
    custom_name: Signal<String>,
    custom_cmd: Signal<String>,
}
impl EngineEditor {
    fn form(
        self,
        directory: &RuntimeDirectoryState,
        detail_cbs: &RuntimesCallbacks,
        dispatch: Option<crate::ui::shell_wave4::SettingsDispatch>,
    ) -> View {
        let Self {
            theme,
            zh,
            wizard_open,
            editor,
            custom_name,
            custom_cmd,
            config_dir,
            args,
            ..
        } = self;
        let revision = directory.revision;
        if wizard_open.get() {
            return self.catalog(directory, detail_cbs);
        }
        if let Some(draft) = editor.get() {
            let send = dispatch.clone();
            return settings_section_card(
                theme,
                if zh {
                    "引擎配置"
                } else {
                    "Engine configuration"
                },
                None,
            )
            .child(text(if zh {"环境变量与 API Key 请在引擎自己的登录或配置界面设置。请勿将密钥填入路径或启动参数。"}else{"Set environment variables and API keys in the engine’s own settings. Keep secrets out of paths and launch arguments."}).text_size(px(FONT_SIZE_META)).text_color(move || theme.get().palette().graphite_soft))
            .child(recessed_input(
                theme,
                move || custom_name.get(),
                if zh { "名称" } else { "Name" },
                "runtime-name",
                move |v| custom_name.set(v.to_owned()),
            ))
            .child(recessed_input(
                theme,
                move || custom_cmd.get(),
                if zh {
                    "可执行文件绝对路径（留空自动探测）"
                } else {
                    "Executable path (blank for discovery)"
                },
                "runtime-cmd",
                move |v| custom_cmd.set(v.to_owned()),
            ))
            .child(recessed_input(
                theme,
                move || config_dir.get(),
                if zh {
                    "配置目录（可选）"
                } else {
                    "Configuration directory"
                },
                "runtime-config-dir",
                move |v| config_dir.set(v.to_owned()),
            ))
            .child(recessed_input(
                theme,
                move || args.get(),
                if zh {
                    "启动参数（每行一个）"
                } else {
                    "Launch arguments (one per line)"
                },
                "runtime-args",
                move |v| args.set(v.to_owned()),
            ))
            .child(
                view()
                    .flex_row()
                    .gap(px(8.0))
                    .child(secondary_button(
                        theme,
                        if zh { "取消" } else { "Cancel" },
                        None,
                        move || editor.set(None),
                    ))
                    .child(primary_button(
                        theme,
                        if zh { "保存" } else { "Save" },
                        None,
                        move || {
                            let mut instance = draft.clone();
                            instance["displayName"] =
                                serde_json::json!(custom_name.get_untracked().trim());
                            let path = custom_cmd.get_untracked();
                            if let Some(obj) = instance.as_object_mut() {
                                for key in ["createdAt", "updatedAt", "builtin", "binaryPath"] {
                                    obj.remove(key);
                                }
                                obj.remove("configDir");
                                let cfg = config_dir.get_untracked();
                                if !cfg.trim().is_empty() {
                                    obj.insert("configDir".into(), serde_json::json!(cfg.trim()));
                                }
                                obj.insert(
                                    "launchArgs".into(),
                                    serde_json::json!(
                                        args.get_untracked()
                                            .lines()
                                            .filter(|s| !s.is_empty())
                                            .collect::<Vec<_>>()
                                    ),
                                );
                                if !path.trim().is_empty() {
                                    obj.insert("binaryPath".into(), serde_json::json!(path.trim()));
                                }
                            }
                            if let Some(send) = &send {
                                (send.0)(crate::state::AppCommand::SaveRuntime {
                                    revision,
                                    instance,
                                });
                            }
                        },
                    )),
            );
        }
        view()
    }
}

fn runtime_subtitle(version: &str, count: usize, zh: bool) -> String {
    let models = format!("{count} {}", if zh { "模型" } else { "models" });
    [version.trim(), &models]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}
#[test]
fn pi_without_version_has_no_separator() {
    assert_eq!(runtime_subtitle(" ", 0, true), "0 模型");
    assert_eq!(runtime_subtitle("2.6", 4, false), "2.6 · 4 models");
}
