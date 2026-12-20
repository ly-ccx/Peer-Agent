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

use nsh_core::{
    element::{View, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{RuntimeDirectoryEntry, RuntimeDirectoryState},
    ui::{
        airspace::{OVERLAY_OVERFLOW_MENU, OverlayAirspaceCoordinator},
        controls::{
            OverflowMenuAction, neutral_badge, overflow_ellipsis_menu, primary_button,
            raised_section_card, recessed_input, secondary_button, segmented_control, settings_row,
            settings_section_card, stat_summary_cell, status_dot,
        },
        icons::{PeerIconName, executor_brand_icon, peer_icon},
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
    pub on_install_managed: Rc<dyn Fn(String)>,
    pub on_release_pool: Rc<dyn Fn()>,
    pub on_open_providers: Rc<dyn Fn()>,
}

/// Renders the exact `276pt` master list + 100% full-width detail Execution Engines page.
#[allow(clippy::too_many_arguments)]
pub fn runtimes_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    directory: RuntimeDirectoryState,
    provider_model_count: usize,
    airspace: OverlayAirspaceCoordinator,
    callbacks: RuntimesCallbacks,
) -> View {
    let initial_id = directory
        .entries
        .first()
        .map(|e| e.instance_id.clone())
        .unwrap_or_else(|| "local:peer".to_owned());
    let selected_id = signal(initial_id);
    let detail_tab = signal(0usize);
    let wizard_open = signal(false);
    let custom_name = signal(String::new());
    let custom_cmd = signal(String::new());
    let overflow_open = signal(false);

    let p = theme.get().palette();
    let dark = theme.get().is_dark();

    let entries = directory.entries.clone();
    let pool_idle = directory.idle_pool_processes;
    let pool_active = directory.active_pool_processes;
    let install_banner = directory.last_install_status.clone();

    let release_cb = Rc::clone(&callbacks.on_release_pool);

    // Left 276pt master column (single-line version & status tags, zero line wrap)
    let mut master_list = view().w_full().flex_col().gap(px(4.0));
    for entry in &entries {
        let eid = entry.instance_id.clone();
        let eid_press = eid.clone();
        let entry_name = entry.display_name.clone();
        let version_lbl = entry.version_label.clone();
        let status_lbl = entry.status_label.clone();
        let kind = entry.kind.clone();
        let acp_id = entry.acp_product_id.clone();
        let is_default = entry.is_default;
        let tone = if entry.cli_missing {
            StatusTone::Warn
        } else if entry.admitted {
            StatusTone::Good
        } else {
            StatusTone::Neutral
        };
        let hover_bg = p.paper_hover;

        master_list = master_list.child(dynamic(move || {
            let pal = theme.get().palette();
            let is_sel = selected_id.get() == eid;
            let press_id = eid_press.clone();

            view()
                .w_full()
                .px(px(10.0))
                .py(px(10.0))
                .rounded(px(RADIUS_ROW))
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .cursor_pointer()
                .bg(if is_sel {
                    pal.paper_raised
                } else {
                    pal.paper_sunken.opacity(0.0)
                })
                .when(is_sel, |v| v.border_1().border_color(pal.hairline))
                .hover(move |s| if is_sel { s } else { s.bg(hover_bg) })
                .on_press(move || {
                    overflow_open.set(false);
                    airspace.set_open(OVERLAY_OVERFLOW_MENU, false);
                    selected_id.set(press_id.clone());
                })
                .label(entry_name.clone())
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
                                    r.child(neutral_badge(
                                        theme,
                                        if zh { "默认" } else { "Default" },
                                    ))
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
                                        .child(status_dot(tone, 6.0, None, pal))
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
            view()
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
                    .text_color(p.graphite_base),
                )
                .child(secondary_button(
                    theme,
                    if zh { "添加" } else { "Add" },
                    Some(PeerIconName::Plus),
                    move || wizard_open.update(|v| *v = !*v),
                )),
        )
        .child(
            raised_section_card(theme)
                .w_full()
                .p(px(8.0))
                .flex_col()
                .child(scroll().max_h(px(440.0)).child(master_list)),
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
                            .text_color(p.graphite_base),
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
    let detail_column = view()
        .flex_1()
        .min_w_0()
        .flex_col()
        .gap(px(18.0))
        .child(dynamic(move || {
            let pal = theme.get().palette();
            let is_dark = theme.get().is_dark();

            // Optional AddRuntimeWizard sheet
            let wizard_block = if wizard_open.get() {
                let install_gemini = Rc::clone(&detail_cbs.on_install_managed);
                let install_custom = Rc::clone(&detail_cbs.on_install_managed);
                settings_section_card(
                    theme,
                    if zh {
                        "添加或受管安装执行引擎"
                    } else {
                        "Add or Install Execution Engine"
                    },
                    Some(
                        if zh {
                            "一键受管部署官方 ACP 引擎，或登记自定义本机可执行路径。"
                        } else {
                            "Deploy managed ACP runtimes or register a custom local executable."
                        }
                        .to_owned(),
                    ),
                )
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .child(view().flex_1().child(recessed_input(
                            theme,
                            move || custom_name.get(),
                            if zh {
                                "自定义引擎名称（如 OpenCode）"
                            } else {
                                "Runtime display name"
                            },
                            "runtime-name",
                            move |v| custom_name.set(v.to_owned()),
                        )))
                        .child(view().flex_1().child(recessed_input(
                            theme,
                            move || custom_cmd.get(),
                            if zh {
                                "可执行文件路径或 ACP 启动命令"
                            } else {
                                "Binary path or ACP command"
                            },
                            "runtime-cmd",
                            move |v| custom_cmd.set(v.to_owned()),
                        )))
                        .child(primary_button(
                            theme,
                            if zh { "受管部署" } else { "Install" },
                            Some(PeerIconName::Download),
                            move || {
                                let target = custom_name.get_untracked();
                                let id = if target.trim().is_empty() {
                                    "gemini".to_owned()
                                } else {
                                    target.trim().to_ascii_lowercase()
                                };
                                install_custom(id);
                                wizard_open.set(false);
                            },
                        )),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(secondary_button(
                            theme,
                            if zh {
                                "一键安装 Gemini CLI"
                            } else {
                                "Install Gemini CLI"
                            },
                            Some(PeerIconName::Download),
                            move || {
                                install_gemini("gemini".to_owned());
                                wizard_open.set(false);
                            },
                        ))
                        .child(secondary_button(
                            theme,
                            if zh { "收起向导" } else { "Close wizard" },
                            None,
                            move || wizard_open.set(false),
                        )),
                )
            } else {
                view()
            };

            let cur_id = selected_id.get();
            let Some(entry) = detail_entries
                .iter()
                .find(|e| e.instance_id == cur_id)
                .or_else(|| detail_entries.first())
            else {
                return view().child(wizard_block);
            };

            render_runtime_detail(
                theme,
                zh,
                is_dark,
                entry,
                provider_model_count,
                detail_tab,
                overflow_open,
                airspace,
                detail_cbs.clone(),
                wizard_block,
                install_banner.clone(),
                pal,
            )
        }));

    view()
        .w_full()
        .flex_row()
        .items_start()
        .gap(px(24.0))
        .child(master_column)
        .child(detail_column)
}

#[allow(clippy::too_many_arguments)]
fn render_runtime_detail(
    theme: Signal<FrostTheme>,
    zh: bool,
    dark: bool,
    entry: &RuntimeDirectoryEntry,
    provider_model_count: usize,
    detail_tab: Signal<usize>,
    overflow_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    cbs: RuntimesCallbacks,
    wizard_block: View,
    install_banner: Option<String>,
    p: crate::ui::theme::FrostPalette,
) -> View {
    let eid_primary = entry.instance_id.clone();
    let eid_default = entry.instance_id.clone();
    let eid_probe = entry.kind.clone();
    let eid_install = entry
        .acp_product_id
        .clone()
        .unwrap_or_else(|| entry.instance_id.clone());

    let primary_action_btn = if entry.cli_missing && entry.managed_install_supported {
        let install_cb = Rc::clone(&cbs.on_install_managed);
        primary_button(
            theme,
            if zh { "一键安装" } else { "Install" },
            Some(PeerIconName::Download),
            move || install_cb(eid_install.clone()),
        )
    } else if !entry.is_default {
        let def_cb = Rc::clone(&cbs.on_set_default);
        primary_button(
            theme,
            if zh {
                "设为默认引擎"
            } else {
                "Set as default"
            },
            Some(PeerIconName::Check),
            move || def_cb(eid_default.clone()),
        )
    } else {
        let probe_cb = Rc::clone(&cbs.on_probe);
        primary_button(
            theme,
            if zh { "重新探测" } else { "Probe engine" },
            Some(PeerIconName::Refresh),
            move || probe_cb(eid_probe.clone()),
        )
    };

    // Restrained header actions: STRICTLY 1 primary button + `···` borderless overflow menu!
    let probe_menu_cb = Rc::clone(&cbs.on_probe);
    let probe_kind = entry.kind.clone();
    let def_menu_cb = Rc::clone(&cbs.on_set_default);
    let rel_menu_cb = Rc::clone(&cbs.on_release_pool);
    let prov_menu_cb = Rc::clone(&cbs.on_open_providers);
    let mut overflow_items = vec![
        OverflowMenuAction {
            key: "probe".to_owned(),
            label: if zh {
                "重新探测引擎"
            } else {
                "Re-probe runtime"
            }
            .to_owned(),
            icon: Some(PeerIconName::Refresh),
            danger: false,
            on_select: Rc::new(move || probe_menu_cb(probe_kind.clone())),
        },
        OverflowMenuAction {
            key: "release".to_owned(),
            label: if zh {
                "释放空闲进程"
            } else {
                "Release idle pool"
            }
            .to_owned(),
            icon: Some(PeerIconName::Stop),
            danger: false,
            on_select: Rc::new(move || rel_menu_cb()),
        },
    ];
    if !entry.is_default {
        overflow_items.push(OverflowMenuAction {
            key: "default".to_owned(),
            label: if zh {
                "设为全局默认"
            } else {
                "Set global default"
            }
            .to_owned(),
            icon: Some(PeerIconName::Check),
            danger: false,
            on_select: Rc::new(move || def_menu_cb(eid_primary.clone())),
        });
    }
    if entry.is_builtin {
        overflow_items.push(OverflowMenuAction {
            key: "providers".to_owned(),
            label: if zh {
                "前往模型提供商"
            } else {
                "Open model providers"
            }
            .to_owned(),
            icon: Some(PeerIconName::ArrowRight),
            danger: false,
            on_select: Rc::new(move || prov_menu_cb()),
        });
    }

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
                        .bg(p.paper_raised)
                        .border_1()
                        .border_color(p.hairline)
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
                                .child(neutral_badge(theme, entry.protocol_label.clone()))
                                .child(neutral_badge(theme, entry.version_label.clone())),
                        )
                        .child(
                            text(format!("{} · {}", entry.status_label, entry.instance_id))
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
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
                .child(overflow_ellipsis_menu(
                    theme,
                    overflow_open,
                    if zh { "更多操作" } else { "More actions" },
                    overflow_items,
                    Rc::new(move |is_open| {
                        airspace.set_open(OVERLAY_OVERFLOW_MENU, is_open);
                    }),
                )),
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
            Some(entry.binary_path.clone().unwrap_or_else(|| {
                if zh {
                    "未检测到本机路径"
                } else {
                    "Not detected"
                }
                .to_owned()
            })),
            neutral_badge(theme, entry.protocol_label.clone()),
        ))
        .child(settings_row(
            theme,
            if zh {
                "隔离配置目录"
            } else {
                "Isolated config dir"
            },
            Some(
                entry
                    .config_dir
                    .clone()
                    .unwrap_or_else(|| "~/.peer-agent".to_owned()),
            ),
            neutral_badge(
                theme,
                if zh {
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
            Some(entry.diagnostic.clone().unwrap_or_else(|| {
                if zh {
                    "探测正常：已通过本地 Runtime Projection 边界校验，零绕过路径。"
                } else {
                    "Healthy probe: routed through local Runtime Projection with zero bypass."
                }
                .to_owned()
            })),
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
                    "Admitted"
                } else {
                    "Pending"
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
                    if zh {
                        "全局默认引擎"
                    } else {
                        "Global default"
                    },
                    if entry.is_default {
                        if zh {
                            "当前全局默认"
                        } else {
                            "Current default"
                        }
                    } else if zh {
                        "可选按需切换"
                    } else {
                        "Available on demand"
                    },
                    Some(entry.protocol_label.clone()),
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

            let open_prov = Rc::clone(&cbs.on_open_providers);
            let guidance_card = raised_section_card(theme)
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
                                if zh {
                                    "Peer Core 内置全能力引擎"
                                } else {
                                    "Peer Core Built-in Engine"
                                }
                            } else if entry.cli_missing {
                                if zh {
                                    "尚未检测到本机 CLI 可执行文件"
                                } else {
                                    "Local CLI executable not found"
                                }
                            } else if zh {
                                "外部 ACP 引擎已通过本地安全投影接入"
                            } else {
                                "External ACP runtime connected via local projection"
                            })
                            .text_size(px(FONT_SIZE_BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base),
                        )
                        .child(
                            text(if entry.is_builtin {
                                if zh {
                                    "直接复用「模型提供商」中配置的全部 API Key 与 OAuth 订阅模型，零外部 CLI 依赖，完整支持任务书与证据链。"
                                } else {
                                    "Reuses every API key and OAuth subscription from Model Providers with zero external CLI."
                                }
                            } else if entry.cli_missing {
                                if zh {
                                    "点击右上角「一键安装」即可安全部署到 Peer 受管目录，或在「权限与目录」标签指定已有本机路径。"
                                } else {
                                    "Click Install above to deploy into the Peer managed directory, or specify a local path."
                                }
                            } else if zh {
                                "所有可用模型与思考力度档位均由本机引擎实时探测返回，可在对话底部三合一胶囊随时无损切换。"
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
                });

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
                    "核心实时探测模型清单"
                } else {
                    "Dynamically Probed Models"
                },
                Some(
                    if zh {
                        "零前端硬编码：以下模型列表完全由本地 Peer Core 探测结果驱动。"
                    } else {
                        "Zero hardcoded models: populated strictly from Peer Core runtime probes."
                    }
                    .to_owned(),
                ),
            )
            .child(if entry.models.is_empty() {
                view().child(
                    text(if zh {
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
                .child(models_card)
        }
    };

    view()
        .w_full()
        .flex_col()
        .gap(px(18.0))
        .child(wizard_block)
        .when_some(install_banner, |col, msg| {
            col.child(
                view()
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(p.state_success_soft)
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(peer_icon(PeerIconName::Check, 14.0, p.state_success))
                    .child(
                        text(msg)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_base),
                    ),
            )
        })
        .child(header)
        .child(tabs_strip)
        .child(tab_body)
}
