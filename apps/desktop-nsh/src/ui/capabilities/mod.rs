//! `CapabilityWorkbench` (`CapabilityWorkbench.tsx` 1:1):
//! - Borderless segmented tabs: **`已安装 Skills`** / **`SkillHub 市场`** /
//!   **`Qoder 市场`** (ADR 136 preserved!) / **`MCP 服务`**;
//! - Market search, category/taxonomy filter, pagination, target workspace selector,
//!   one-click install, Skill Detail preview panel, and Local ZIP upload via `pick_files`;
//! - MCP server registration, enable/disable toggle, manifest refresh, OAuth authorization
//!   loop (`oauth.prompt`), and Runtime-Projected tool list viewer.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{AnyElement, View, overlay, scroll},
    geometry::px,
    picker::FilePickRequest,
    prelude::*,
};

use crate::{
    rpc::{
        BotListItem, CapabilityWorkbenchState, CapabilityWorkbenchTab, MarketplaceSkillItem,
        McpServerRecord, OAuthSessionPhase, OAuthSessionState,
    },
    ui::{
        controls::{
            icon_button, neutral_badge, popover_card, primary_button, raised_section_card,
            recessed_input, secondary_button, segmented_control, settings_row,
            settings_section_card, status_dot,
        },
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostTheme,
            RADIUS_PANEL, RADIUS_PILL, RADIUS_ROW, StatusTone,
        },
    },
};

/// Callback bundle connecting [`capability_workbench_overlay`] to `shell.rs` and `RuntimeBridge`.
#[derive(Clone)]
pub struct CapabilityCallbacks {
    pub on_close: Rc<dyn Fn()>,
    pub on_toggle_skill: Rc<dyn Fn(String, Option<String>, bool)>,
    pub on_install_market_skill: Rc<dyn Fn(String, String, Option<String>)>,
    pub on_toggle_mcp: Rc<dyn Fn(String, bool)>,
    pub on_refresh_mcp: Rc<dyn Fn(String)>,
    pub on_start_mcp_oauth: Rc<dyn Fn(String)>,
    pub on_submit_oauth_code: Rc<dyn Fn(String, String)>,
    pub on_cancel_oauth: Rc<dyn Fn(Option<String>)>,
    pub on_register_mcp: Rc<dyn Fn(McpServerRecord)>,
}

/// Renders the Frost v2 `CapabilityWorkbench` modal overlay (preserving ADR 136 Qoder Market!).
#[allow(clippy::too_many_arguments)]
pub fn capability_workbench_overlay(
    presence: crate::ui::motion::Presence,
    theme: Signal<FrostTheme>,
    zh: bool,
    state: CapabilityWorkbenchState,
    oauth_session: Option<OAuthSessionState>,
    bots: Vec<BotListItem>,
    initial_tab: CapabilityWorkbenchTab,
    callbacks: CapabilityCallbacks,
) -> AnyElement {
    let p = theme.get().palette();
    let tab_sig = signal(match initial_tab {
        CapabilityWorkbenchTab::InstalledSkills => 0usize,
        CapabilityWorkbenchTab::SkillHubMarket => 1usize,
        CapabilityWorkbenchTab::QoderMarket => 2usize,
        CapabilityWorkbenchTab::McpServices => 3usize,
    });
    let market_query = signal(String::new());
    let category_sig = signal("全部".to_owned());
    let page_sig = signal(1usize);
    let target_ws_idx = signal(0usize);
    let detail_title = signal(Option::<(String, String)>::None);
    let upload_notice = signal(Option::<String>::None);
    let show_add_mcp = signal(false);
    let mcp_name_sig = signal(String::new());
    let mcp_url_sig = signal(String::new());
    let mcp_oauth_code_sig = signal(String::new());

    let close_bg = Rc::clone(&callbacks.on_close);
    let close_x = Rc::clone(&callbacks.on_close);

    let ws_options: Vec<(usize, String)> = bots
        .iter()
        .enumerate()
        .map(|(i, b)| (i, b.display_name().to_owned()))
        .collect();

    let dispatch = use_context::<crate::ui::shell_wave4::SettingsDispatch>();
    let load = dispatch.clone();
    let files_bots = bots.clone();
    let surface = use_context::<crate::ui::shell_wave4::SurfaceState>();
    effect(move || {
        let tab = tab_sig.get();
        if let Some(cb) = &load
            && (tab == 1 || tab == 2)
        {
            (cb.0)(crate::state::AppCommand::LoadMarket(tab == 2))
        }
    });
    let modal_card = popover_card(theme)
        .w(move||px(820_f32.min(nsh_core::element::window().width.0-32.))).h(move||px(700_f32.min(nsh_core::element::window().height.0-36.)))
        .rounded(px(RADIUS_PANEL))
        .p(px(20.0))
        .flex_col()
        .gap(px(14.0))
        // Header
        .child(
            view()
                .w_full()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            text(if zh { "能力与扩展工作台" } else { "Capability Workbench" })
                                .text_size(px(FONT_SIZE_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(if zh {
                                "管理本机技能、浏览技能市场，或连接 MCP 服务。"
                            } else {
                                "Manage Installed Skills, SkillHub, Qoder Market, and MCP Services."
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
                            if zh { "本地上传 ZIP" } else { "Upload ZIP" },
                            Some(PeerIconName::Package),
                            move || {
                                let send=dispatch.clone();
                                let path=files_bots.get(target_ws_idx.get_untracked()).filter(|b|!b.is_global()).map(|b|b.workspace_id.clone());
                                let _task=spawn(async move {
                                    let files=pick_files(FilePickRequest::new(false,1)).await;
                                    if let Some(file)=files.first() {
                                        if !file.name.to_lowercase().ends_with(".zip") || file.data.is_empty(){let _=upload_notice.try_set(Some(if zh{"请选择可读取的 ZIP 文件"}else{"Select a readable ZIP"}.into()));return}
                                        if let Some(send)=send{(send.0)(crate::state::AppCommand::UploadSkill(crate::ui::bot_settings::cat_workshop::encode_base64(file.data.as_ref()),path))}
                                    }
                                });
                            },
                        ))
                        .child(icon_button(
                            theme,
                            PeerIconName::Close,
                            14.0,
                            30.0,
                            if zh { "关闭" } else { "Close" },
                            || false,
                            move || close_x(),
                        )),
                ),
        )
        // Borderless 4-tab switcher (strictly preserves Qoder Market per ADR 136!)
        .child(
            view()
                .w_full()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(segmented_control(
                    theme,
                    tab_sig,
                    vec![
                        (
                            0usize,
                            if zh { "已安装 Skills" } else { "Installed Skills" }.to_owned(),
                        ),
                        (
                            1usize,
                            if zh { "SkillHub 市场" } else { "SkillHub" }.to_owned(),
                        ),
                        (
                            2usize,
                            if zh { "Qoder 市场" } else { "Qoder Market" }.to_owned(),
                        ),
                        (
                            3usize,
                            if zh { "MCP 服务" } else { "MCP Services" }.to_owned(),
                        ),
                    ],
                ))
                .when(!ws_options.is_empty(), |r| {
                    r.child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                text(if zh { "目标工作区" } else { "Target" })
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(p.graphite_fade),
                            )
                            .child(crate::ui::native_menu::picker(theme,target_ws_idx,ws_options,Rc::new(|_|{}))),
                    )
                }),
        )
        .child(crate::ui::shell_wave4::feedback(theme,zh))
        // Optional feedback / upload / detail notice
        .child(dynamic(move || {
            let pal = theme.get().palette();
            let fb = upload_notice.get().or_else(||surface.and_then(|s|s.0.with(|s|s.capabilities.last_feedback.clone())));
            let Some(msg) = fb else {
                return view();
            };
            view()
                .w_full()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(RADIUS_ROW))
                .bg(pal.state_success_soft)
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(peer_icon(PeerIconName::Check, 14.0, pal.state_success))
                .child(
                    text(msg)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(pal.graphite_base),
                )
        }))
        .child(dynamic(move || {
            let pal = theme.get().palette();
            let Some((title, body)) = detail_title.get() else {
                return view();
            };
            raised_section_card(theme)
                .w_full()
                .p(px(12.0))
                .flex_col()
                .gap(px(6.0))
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text(title)
                                .text_size(px(FONT_SIZE_BODY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.graphite_base),
                        )
                        .child(secondary_button(
                            theme,
                            if zh { "收起详情" } else { "Hide detail" },
                            None,
                            move || detail_title.set(None),
                        )),
                )
                .child(
                    text(body)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(pal.graphite_soft),
                )
        }))
        // Main scrollable workbench body
        .child(scroll().flex_1().w_full().child(dynamic(move || {
            let pal = theme.get().palette();
            let target_ws = bots
                .get(target_ws_idx.get()).filter(|b|!b.is_global())
                .map(|b| b.workspace_id.clone());

            let latest=surface.map(|s|s.0.with(|s|s.capabilities.clone()));
            let state=latest.as_ref().unwrap_or(&state);
            match tab_sig.get() {
                0 => {
                    let mut col = view().w_full().flex_col().gap(px(10.0));
                    if state.installed_skills.is_empty(){col=col.child(text(if zh{"还没有安装技能。可从市场选择，或导入本地技能包。"}else{"No skills installed. Browse the markets or import a ZIP."}).text_color(pal.graphite_soft));}
                    for sk in &state.installed_skills {
                        let sid = sk.skill_id.clone();
                        let path=sk.scope_workspace_id.clone();
                        let next_en = !sk.enabled;
                        let toggle_cb = Rc::clone(&callbacks.on_toggle_skill);
                        let det_title = sk.name.clone();
                        let det_body = sk.detail_markdown.clone();

                        col = col.child(
                            raised_section_card(theme)
                                .w_full()
                                .p(px(14.0))
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(12.0))
                                .child(
                                    view()
                                        .flex_1()
                                        .min_w_0()
                                        .flex_col()
                                        .gap(px(4.0))
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(status_dot(
                                                    if sk.enabled {
                                                        StatusTone::Success
                                                    } else {
                                                        StatusTone::Idle
                                                    },
                                                    7.0,
                                                    None,
                                                    pal,
                                                ))
                                                .child(
                                                    text(sk.name.clone())
                                                        .text_size(px(FONT_SIZE_BODY))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.graphite_base),
                                                )
                                                .child(neutral_badge(theme, if sk.scope_workspace_id.is_some(){if zh{"项目"}else{"Project"}}else if zh{"全局"}else{"Global"}))
                                                .child(neutral_badge(
                                                    theme,
                                                    format!("v{}", sk.version),
                                                )),
                                        )
                                        .child(
                                            text(sk.summary.clone())
                                                .text_size(px(FONT_SIZE_META))
                                                .text_color(pal.graphite_soft),
                                        ),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(secondary_button(
                                            theme,
                                            if zh { "详情" } else { "Detail" },
                                            None,
                                            move || {
                                                detail_title
                                                    .set(Some((det_title.clone(), det_body.clone())));
                                            },
                                        ))
                                        .child(secondary_button(
                                            theme,
                                            if sk.enabled {
                                                if zh { "停用" } else { "Disable" }
                                            } else if zh {
                                                "启用"
                                            } else {
                                                "Enable"
                                            },
                                            None,
                                            move || toggle_cb(sid.clone(),path.clone(), next_en),
                                        )).child(crate::ui::controls::confirm_removal(theme,zh,true,crate::state::AppCommand::UninstallSkill(sk.skill_id.clone(),sk.scope_workspace_id.clone()))),
                                ),
                        );
                    }
                    col
                }
                1 => render_market_tab(
                    theme,
                    zh,
                    "skillhub",
                    &state.skillhub_items,
                    &state.skillhub_categories,
                    market_query,
                    category_sig,
                    page_sig,
                    detail_title,
                    target_ws,
                    Rc::clone(&callbacks.on_install_market_skill),
                ),
                2 => render_market_tab(
                    theme,
                    zh,
                    "qoder",
                    &state.qoder_items,
                    &state.qoder_taxonomies,
                    market_query,
                    category_sig,
                    page_sig,
                    detail_title,
                    target_ws,
                    Rc::clone(&callbacks.on_install_market_skill),
                ),
                _ => {
                    let reg_cb = Rc::clone(&callbacks.on_register_mcp);
                    let mut col = view()
                        .w_full()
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
                                        "授权后，机器人可使用已启用服务提供的工具。"
                                    } else {
                                        "All MCP servers project governed tools through Runtime Projection."
                                    })
                                    .text_size(px(FONT_SIZE_META))
                                    .text_color(pal.graphite_soft),
                                )
                                .child(secondary_button(
                                    theme,
                                    if zh { "注册 MCP 服务" } else { "Register MCP" },
                                    Some(PeerIconName::Plus),
                                    move || show_add_mcp.update(|v| *v = !*v),
                                )),
                        );

                    if show_add_mcp.get() {
                        col = col.child(
                            settings_section_card(
                                theme,
                                if zh { "注册新 MCP 服务" } else { "Register New MCP Server" },
                                None,
                            )
                            .child(settings_row(
                                theme,
                                if zh { "服务名称" } else { "Server name" },
                                None,
                                view().w(px(300.0)).child(recessed_input(
                                    theme,
                                    move || mcp_name_sig.get(),
                                    "e.g. Sentry MCP",
                                    "mcp-name",
                                    move |v| mcp_name_sig.set(v.to_owned()),
                                )),
                            ))
                            .child(settings_row(
                                theme,
                                if zh { "Streamable HTTP 服务地址" } else { "Streamable HTTP URL" },
                                None,
                                view().w(px(300.0)).child(recessed_input(
                                    theme,
                                    move || mcp_url_sig.get(),
                                    "https://mcp.example.com/mcp",
                                    "mcp-url",
                                    move |v| mcp_url_sig.set(v.to_owned()),
                                )),
                            ))
                            .child(
                                view()
                                    .w_full()
                                    .flex_row()
                                    .justify_end()
                                    .gap(px(8.0))
                                    .child(primary_button(
                                        theme,
                                        if zh { "添加服务" } else { "Add server" },
                                        Some(PeerIconName::Check),
                                        move || {
                                            let n = mcp_name_sig.get_untracked();
                                            let u = mcp_url_sig.get_untracked();
                                            if !n.trim().is_empty() {
                                                reg_cb(McpServerRecord {
                                                    server_id: format!(
                                                        "mcp-{}",
                                                        n.trim().to_ascii_lowercase().replace(' ', "-")
                                                    ),
                                                    name: n.trim().to_owned(),
                                                    transport: "streamable_http".to_owned(),
                                                    endpoint_or_command: u.trim().to_owned(),
                                                    enabled: true,
                                                    connected: false,
                                                    requires_oauth: false,
                                                    oauth_authorized: false,
                                                    last_status: "已注册 · 待刷新清单".to_owned(),
                                                    projected_tools: Vec::new(),
                                                });
                                                mcp_name_sig.set(String::new());
                                                mcp_url_sig.set(String::new());
                                                show_add_mcp.set(false);
                                            }
                                        },
                                    )),
                            ),
                        );
                    }

                    // Active MCP OAuth prompt banner when running
                    if let Some(ref sess) = oauth_session
                        && sess.domain == "mcp"
                    {
                        let sid_sub = sess.session_id.clone();
                        let sid_can = sess.session_id.clone();
                        let sub_cb = Rc::clone(&callbacks.on_submit_oauth_code);
                        let can_cb = Rc::clone(&callbacks.on_cancel_oauth);
                        let status_txt = match sess.status {
                            OAuthSessionPhase::Completed => {
                                if zh { "MCP OAuth 已完成" } else { "MCP OAuth completed" }
                            }
                            OAuthSessionPhase::Cancelled => {
                                if zh { "已取消" } else { "Cancelled" }
                            }
                            _ => if zh { "等待 MCP OAuth 授权" } else { "Awaiting MCP OAuth" },
                        };
                        col = col.child(
                            settings_section_card(theme, status_txt, Some(sess.authorization_url.clone()))
                                .child(
                                    view()
                                        .w_full()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(view().flex_1().child(recessed_input(
                                            theme,
                                            move || mcp_oauth_code_sig.get(),
                                            if zh { "粘贴 MCP 授权码…" } else { "Paste MCP OAuth code…" },
                                            "mcp-oauth-code",
                                            move |v| mcp_oauth_code_sig.set(v.to_owned()),
                                        )))
                                        .child(primary_button(
                                            theme,
                                            if zh { "确认授权" } else { "Confirm" },
                                            Some(PeerIconName::Check),
                                            move || {
                                                sub_cb(
                                                    sid_sub.clone(),
                                                    mcp_oauth_code_sig.get_untracked(),
                                                );
                                            },
                                        ))
                                        .child(secondary_button(
                                            theme,
                                            if zh { "取消" } else { "Cancel" },
                                            None,
                                            move || can_cb(Some(sid_can.clone())),
                                        )),
                                ),
                        );
                    }

                    for srv in &state.mcp_servers {
                        let sid_toggle = srv.server_id.clone();
                        let sid_ref = srv.server_id.clone();
                        let sid_oauth = srv.server_id.clone();
                        let next_en = !srv.enabled;
                        let toggle_cb = Rc::clone(&callbacks.on_toggle_mcp);
                        let ref_cb = Rc::clone(&callbacks.on_refresh_mcp);
                        let oauth_cb = Rc::clone(&callbacks.on_start_mcp_oauth);

                        let tone = if !srv.enabled {
                            StatusTone::Idle
                        } else if srv.connected {
                            StatusTone::Success
                        } else {
                            StatusTone::Warning
                        };

                        let mut tools_row = view().w_full().flex_row().flex_wrap().gap(px(6.0));
                        for tool in &srv.projected_tools {
                            tools_row = tools_row.child(
                                view()
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(RADIUS_PILL))
                                    .bg(pal.paper_sunken)
                                    .child(
                                        text(tool.name.clone())
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .text_color(pal.graphite_base),
                                    ),
                            );
                        }

                        col = col.child(
                            raised_section_card(theme)
                                .w_full()
                                .p(px(14.0))
                                .flex_col()
                                .gap(px(10.0))
                                .child(
                                    view()
                                        .w_full()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(10.0))
                                        .child(
                                            view()
                                                .flex_1()
                                                .min_w_0()
                                                .flex_col()
                                                .gap(px(3.0))
                                                .child(
                                                    view()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap(px(8.0))
                                                        .child(status_dot(tone, 7.0, None, pal))
                                                        .child(
                                                            text(srv.name.clone())
                                                                .text_size(px(FONT_SIZE_BODY))
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(pal.graphite_base),
                                                        )
                                                        .child(neutral_badge(
                                                            theme,
                                                            if srv.transport=="streamable_http"{"HTTP".into()}else{srv.transport.clone()},
                                                        ))
                                                        .child(neutral_badge(
                                                            theme,
                                                            if !srv.enabled{if zh{"已停用"}else{"Disabled"}}else if srv.connected{if zh{"已连接"}else{"Connected"}}else if zh{"未连接"}else{"Disconnected"},
                                                        )),
                                                )
                                                .child(
                                                    text(srv.endpoint_or_command.clone())
                                                        .text_size(px(FONT_SIZE_MICRO))
                                                        .truncate()
                                                        .text_color(pal.graphite_fade),
                                                ),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(6.0))
                                                .when(srv.requires_oauth && !srv.oauth_authorized, |r| {
                                                    r.child(primary_button(
                                                        theme,
                                                        if zh { "OAuth 授权" } else { "Authorize" },
                                                        Some(PeerIconName::Lock),
                                                        move || oauth_cb(sid_oauth.clone()),
                                                    ))
                                                })
                                                .child(secondary_button(
                                                    theme,
                                                    if zh { "刷新清单" } else { "Refresh" },
                                                    Some(PeerIconName::Refresh),
                                                    move || ref_cb(sid_ref.clone()),
                                                ))
                                                .child(secondary_button(
                                                    theme,
                                                    if srv.enabled {
                                                        if zh { "停用" } else { "Disable" }
                                                    } else if zh {
                                                        "启用"
                                                    } else {
                                                        "Enable"
                                                    },
                                                    None,
                                                    move || toggle_cb(sid_toggle.clone(), next_en),
                                                )).child(crate::ui::controls::confirm_removal(theme,zh,true,crate::state::AppCommand::UninstallServer(srv.server_id.clone()))),
                                        ),
                                )
                                .when(!srv.projected_tools.is_empty(), |card| {
                                    card.child(
                                        view()
                                            .w_full()
                                            .flex_col()
                                            .gap(px(5.0))
                                            .child(
                                                text(if zh {
                                                    format!(
                                                        "可用工具 ({})",
                                                        srv.projected_tools.len()
                                                    )
                                                } else {
                                                    format!(
                                                        "Projected tools ({})",
                                                        srv.projected_tools.len()
                                                    )
                                                })
                                                .text_size(px(FONT_SIZE_MICRO))
                                                .text_color(pal.graphite_soft),
                                            )
                                            .child(tools_row),
                                    )
                                }),
                        );
                    }
                    col
                }
            }
        })));

    overlay()
        .pointer_events(move || presence.pointer())
        .accessibility_elements_hidden(move || !presence.interactive.get())
        .on_cancel(move || (callbacks.on_close)())
        .w_full()
        .h_full()
        .child(
            view()
                .absolute()
                .inset_0()
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .bg(p.modal_scrim)
                        .bind_opacity(&presence.scrim)
                        .pointer_events(nsh_core::PointerEvents::None),
                )
                .items_center()
                .justify_center()
                .on_press(move || close_bg())
                .child(presence.bind(view().on_press(|| {}).child(modal_card))),
        )
        .into_element()
}

#[allow(clippy::too_many_arguments)]
fn render_market_tab(
    theme: Signal<FrostTheme>,
    zh: bool,
    market_key: &'static str,
    items: &[MarketplaceSkillItem],
    categories: &[String],
    market_query: Signal<String>,
    category_sig: Signal<String>,
    page_sig: Signal<usize>,
    detail_title: Signal<Option<(String, String)>>,
    target_ws: Option<String>,
    on_install: Rc<dyn Fn(String, String, Option<String>)>,
) -> View {
    let p = theme.get().palette();
    let needle = market_query.get().trim().to_ascii_lowercase();
    let cur_cat = category_sig.get();

    let mut cat_strip = view().w_full().flex_row().flex_wrap().gap(px(6.0));
    for cat in categories {
        let is_sel = *cat == cur_cat;
        let c_val = cat.clone();
        cat_strip = cat_strip.child(
            view()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(RADIUS_PILL))
                .bg(if is_sel { p.keycap_bg } else { p.control_fill })
                .cursor_pointer()
                .on_press(move || {
                    category_sig.set(c_val.clone());
                    page_sig.set(1);
                })
                .label(cat.clone())
                .child(
                    text(cat.clone())
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if is_sel { p.keycap_fg } else { p.graphite_soft }),
                ),
        );
    }

    let filtered: Vec<&MarketplaceSkillItem> = items
        .iter()
        .filter(|it| {
            let cat_ok =
                cur_cat == "全部" || it.category == cur_cat || !categories.contains(&cur_cat);
            let q_ok = needle.is_empty()
                || it.name.to_ascii_lowercase().contains(&needle)
                || it.summary.to_ascii_lowercase().contains(&needle)
                || it.slug.to_ascii_lowercase().contains(&needle);
            cat_ok && q_ok
        })
        .collect();

    let mut cards = view().w_full().flex_col().gap(px(10.0));
    for item in &filtered {
        let slug = item.slug.clone();
        let ws = target_ws.clone();
        let inst_cb = Rc::clone(&on_install);
        let det_t = item.name.clone();
        let det_b = item.detail_markdown.clone();

        cards = cards.child(
            raised_section_card(theme)
                .w_full()
                .p(px(14.0))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    text(item.name.clone())
                                        .text_size(px(FONT_SIZE_BODY))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.graphite_base),
                                )
                                .child(neutral_badge(theme, item.category.clone()))
                                .child(neutral_badge(theme, item.downloads_label.clone())),
                        )
                        .child(
                            text(item.summary.clone())
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_soft),
                        )
                        .child(
                            text(format!("{} · {}", item.market_source, item.author))
                                .text_size(px(FONT_SIZE_MICRO))
                                .text_color(p.graphite_fade),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(secondary_button(
                            theme,
                            if zh { "详情" } else { "Detail" },
                            None,
                            move || detail_title.set(Some((det_t.clone(), det_b.clone()))),
                        ))
                        .child(if item.installed {
                            neutral_badge(theme, if zh { "已安装" } else { "Installed" })
                        } else {
                            primary_button(
                                theme,
                                if zh { "一键安装" } else { "Install" },
                                Some(PeerIconName::Download),
                                move || inst_cb(market_key.to_owned(), slug.clone(), ws.clone()),
                            )
                        }),
                ),
        );
    }

    let cur_page = page_sig.get();
    view()
        .w_full()
        .flex_col()
        .gap(px(12.0))
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(view().flex_1().child(recessed_input(
                    theme,
                    move || market_query.get(),
                    if market_key == "qoder" {
                        if zh {
                            "搜索 Qoder 技能市场…"
                        } else {
                            "Search Qoder Skill Market…"
                        }
                    } else if zh {
                        "搜索 SkillHub 技能市场…"
                    } else {
                        "Search SkillHub Market…"
                    },
                    "market-search-input",
                    move |v| {
                        market_query.set(v.to_owned());
                        page_sig.set(1);
                    },
                )))
                .child(neutral_badge(
                    theme,
                    if market_key == "qoder" {
                        if zh {
                            "Qoder 技能市场"
                        } else {
                            "Qoder Market"
                        }
                    } else {
                        "SkillHub"
                    },
                )),
        )
        .child(cat_strip)
        .child(cards)
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(if zh {
                        format!("第 {cur_page} 页 · 共 {} 项", filtered.len())
                    } else {
                        format!("Page {cur_page} · {} items", filtered.len())
                    })
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_fade),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(secondary_button(
                            theme,
                            if zh { "上一页" } else { "Prev" },
                            None,
                            move || page_sig.update(|pg| *pg = pg.saturating_sub(1).max(1)),
                        ))
                        .child(secondary_button(
                            theme,
                            if zh { "下一页" } else { "Next" },
                            None,
                            move || page_sig.update(|pg| *pg += 1),
                        )),
                ),
        )
}
