//! `BotSettingsTab` Frost v2 slide-over paper-card drawer (`460pt` wide, zero horizontal
//! divider lines, zero bare transparent blocks, Guarded Navigation on unsaved edits,
//! coordinated with `OverlayAirspaceCoordinator` via `OVERLAY_BOT_DRAWER`):
//! 1. 概况与身份 (`CatAvatarWorkshop`, display name, role description, workspace path);
//! 2. 大脑与能力 (Unified Wave 2 3-in-1 Engine/Model/Effort selector, access scope, instructions);
//! 3. 记忆 (Global/Project switches, `MEMORY.md` & `topics/` list, Pending Review Suggestions);
//! 4. 规则与权限 (Bot-scoped standing rules & revoke);
//! 5. 任务与历史 (Active matters summary & quick actions).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{AnyElement, input, overlay, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{
        BotAvatarModel, BotListItem, BotMemoryState, ProjectionSnapshot, RuntimeBinding,
        RuntimeCatalogState, VaultApprovalRuleItem, WorkspaceAccessLevel,
    },
    ui::{
        airspace::OverlayAirspaceCoordinator,
        bot_settings::cat_workshop::cat_avatar_workshop_view,
        composer::runtime_capsule::{
            unified_runtime_capsule_trigger, unified_runtime_popover_overlay,
        },
        controls::{
            choice_strip_on_change, frost_switch_on_change, icon_button, neutral_badge,
            popover_card, primary_button, raised_section_card, recessed_input, secondary_button,
            segmented_control, settings_row, settings_section_card,
        },
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, peer_icon},
        theme::{
            BOT_DRAWER_WIDTH, FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE,
            FrostTheme, RADIUS_CONTROL, RADIUS_PANEL, RADIUS_ROW, SHELL_PADDING,
        },
    },
};

/// Active tab inside [`bot_settings_drawer_overlay`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BotDrawerTab {
    #[default]
    Overview,
    Brain,
    Memory,
    Rules,
    History,
}

impl BotDrawerTab {
    pub const fn to_index(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Brain => 1,
            Self::Memory => 2,
            Self::Rules => 3,
            Self::History => 4,
        }
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Brain,
            2 => Self::Memory,
            3 => Self::Rules,
            4 => Self::History,
            _ => Self::Overview,
        }
    }
}

/// Callback bundle connecting the Bot Settings Drawer to `shell.rs` and `RuntimeBridge`.
#[derive(Clone)]
pub struct BotDrawerCallbacks {
    pub on_close: Rc<dyn Fn()>,
    pub on_save_profile: Rc<dyn Fn(String, String, BotAvatarModel, Option<String>)>,
    pub on_switch_runtime: Rc<dyn Fn(RuntimeBinding)>,
    pub on_set_access: Rc<dyn Fn(WorkspaceAccessLevel)>,
    pub on_set_memory_switches: Rc<dyn Fn(bool, bool)>,
    pub on_resolve_candidate: Rc<dyn Fn(String, bool)>,
    pub on_revoke_rule: Rc<dyn Fn(String)>,
    pub on_new_conversation: Rc<dyn Fn()>,
}

/// Renders the Frost v2 paper-card Bot Settings Drawer overlay with Guarded Navigation.
#[allow(clippy::too_many_arguments)]
pub fn bot_settings_drawer_overlay(
    presence: crate::ui::surface_motion::Presence,
    theme: Signal<FrostTheme>,
    locale: Locale,
    bot: BotListItem,
    custom_avatar_url: Option<String>,
    runtime_catalog: RuntimeCatalogState,
    access_level: WorkspaceAccessLevel,
    memory_state: BotMemoryState,
    approval_rules: Vec<VaultApprovalRuleItem>,
    projection: Option<ProjectionSnapshot>,
    initial_tab: BotDrawerTab,
    airspace: OverlayAirspaceCoordinator,
    callbacks: BotDrawerCallbacks,
) -> AnyElement {
    let zh = locale.is_zh();
    let strings = UiStrings::for_locale(locale);

    let tab_sig = signal(initial_tab.to_index());
    let name_sig = signal(bot.display_name().to_owned());
    let role_sig = signal(bot.profile.role_summary.clone().unwrap_or_default());
    let project_instr_sig = signal(String::new());
    let spec_sig = signal(bot.avatar_spec());
    let custom_img_sig = signal(custom_avatar_url);
    let access_sig = signal(access_level);
    let global_mem_sig = signal(memory_state.global_memory_enabled);
    let proj_mem_sig = signal(memory_state.project_memory_enabled);
    let runtime_pop_open = signal(false);
    let dirty = signal(false);
    let guard_close_prompt = signal(false);

    let (exec_kind, manifest_id) = bot.effective_runtime();
    let exec_kind_owned = exec_kind.map(str::to_owned);
    let manifest_owned = manifest_id.map(str::to_owned);
    let bot_binding = bot.active_runtime_binding.clone();
    let bot_path = bot.path.clone();

    let save_profile_action = {
        let cb = Rc::clone(&callbacks.on_save_profile);
        Rc::new(move || {
            let sp = spec_sig.get_untracked();
            let model = if let Some(img_ref) = custom_img_sig.get_untracked() {
                BotAvatarModel::Image { image_ref: img_ref }
            } else {
                sp.to_model()
            };
            cb(
                name_sig.get_untracked(),
                role_sig.get_untracked(),
                model,
                custom_img_sig.get_untracked(),
            );
            dirty.set(false);
        })
    };

    let request_close = {
        let on_close = Rc::clone(&callbacks.on_close);
        Rc::new(move || {
            if dirty.get_untracked() {
                guard_close_prompt.set(true);
            } else {
                on_close();
            }
        })
    };

    let close_backdrop = Rc::clone(&request_close);
    let close_x = Rc::clone(&request_close);
    let save_header = Rc::clone(&save_profile_action);
    let save_guard = Rc::clone(&save_profile_action);
    let discard_close = Rc::clone(&callbacks.on_close);
    let save_and_close = Rc::clone(&callbacks.on_close);

    let p = theme.get().palette();
    let rt_cat_pop = runtime_catalog.clone();
    let rt_bind_pop = bot_binding.clone();

    let drawer_card = popover_card(theme)
        .w(px(BOT_DRAWER_WIDTH))
        .h_full()
        .rounded(px(RADIUS_PANEL)).border_curve(crate::ui::theme::CURVE)
        .p(px(18.0))
        .flex_col()
        .gap(px(14.0))
        // Drawer Header (zero horizontal line)
        .child(
            view()
                .w_full()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    view()
                        .flex_col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(2.0))
                        .child(
                            text(if zh { "机器人设置" } else { "Bot Settings" })
                                .text_size(px(FONT_SIZE_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(bot.display_name().to_owned())
                                .text_size(px(FONT_SIZE_MICRO))
                                .truncate()
                                .text_color(p.graphite_soft),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(primary_button(
                            theme,
                            if zh { "保存" } else { "Save" },
                            Some(PeerIconName::Check),
                            move || save_header(),
                        ))
                        .child(icon_button(
                            theme,
                            PeerIconName::Close,
                            14.0,
                            30.0,
                            if zh { "关闭抽屉" } else { "Close drawer" },
                            || false,
                            move || close_x(),
                        )),
                ),
        )
        // Guarded Navigation inline warning bar when closing with unsaved edits
        .child(dynamic(move || {
            if !guard_close_prompt.get() {
                return view();
            }
            let pal = theme.get().palette();
            let disc = Rc::clone(&discard_close);
            let sv = Rc::clone(&save_guard);
            let sv_cls = Rc::clone(&save_and_close);
            raised_section_card(theme)
                .w_full()
                .p(px(12.0))
                .flex_col()
                .gap(px(10.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(peer_icon(PeerIconName::Warning, 14.0, pal.state_warn))
                        .child(
                            text(if zh {
                                "有未保存的机器人修改，关闭前请确认："
                            } else {
                                "Unsaved bot edits. Choose how to proceed:"
                            })
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.graphite_base),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .gap(px(6.0))
                        .child(secondary_button(
                            theme,
                            if zh { "留在此页" } else { "Stay" },
                            None,
                            move || guard_close_prompt.set(false),
                        ))
                        .child(secondary_button(
                            theme,
                            if zh { "放弃修改" } else { "Discard" },
                            None,
                            move || {
                                dirty.set(false);
                                guard_close_prompt.set(false);
                                disc();
                            },
                        ))
                        .child(primary_button(
                            theme,
                            if zh { "保存并关闭" } else { "Save & close" },
                            None,
                            move || {
                                sv();
                                guard_close_prompt.set(false);
                                sv_cls();
                            },
                        )),
                )
        }))
        // 5-tab borderless segmented bar
        .child(segmented_control(
            theme,
            tab_sig,
            vec![
                (0usize, if zh { "概况" } else { "Profile" }.to_owned()),
                (1usize, if zh { "大脑" } else { "Brain" }.to_owned()),
                (2usize, if zh { "记忆" } else { "Memory" }.to_owned()),
                (3usize, if zh { "规则" } else { "Rules" }.to_owned()),
                (4usize, if zh { "任务" } else { "History" }.to_owned()),
            ],
        ))
        // Scrollable paper-card body (zero horizontal rules!)
        .child(scroll().flex_1().w_full().child(dynamic(move || {
            let pal = theme.get().palette();
            match BotDrawerTab::from_index(tab_sig.get()) {
                BotDrawerTab::Overview => {
                    let save_auto = Rc::clone(&save_profile_action);
                    let save_img = Rc::clone(&save_profile_action);
                    view()
                        .w_full()
                        .flex_col()
                        .gap(px(14.0))
                        .child(cat_avatar_workshop_view(
                            theme,
                            zh,
                            spec_sig,
                            custom_img_sig,
                            exec_kind_owned.clone(),
                            manifest_owned.clone(),
                            Rc::new(move |_| {
                                dirty.set(true);
                                save_auto();
                            }),
                            Rc::new(move |_| {
                                dirty.set(true);
                                save_img();
                            }),
                        ))
                        .child(
                            settings_section_card(
                                theme,
                                if zh { "身份与工作目录" } else { "Identity & Workspace" },
                                None,
                            )
                            .child(settings_row(
                                theme,
                                if zh { "名称" } else { "Name" },
                                None,
                                view().w(px(230.0)).child(recessed_input(
                                    theme,
                                    move || name_sig.get(),
                                    "Bot name",
                                    "bot-display-name",
                                    move |v| {
                                        name_sig.set(v.to_owned());
                                        dirty.set(true);
                                    },
                                )),
                            ))
                            .child(settings_row(
                                theme,
                                if zh { "职责说明" } else { "Role" },
                                None,
                                view().w(px(230.0)).child(recessed_input(
                                    theme,
                                    move || role_sig.get(),
                                    if zh { "简述该机器人分工…" } else { "Bot responsibilities…" },
                                    "bot-role-desc",
                                    move |v| {
                                        role_sig.set(v.to_owned());
                                        dirty.set(true);
                                    },
                                )),
                            ))
                            .child(settings_row(
                                theme,
                                if zh { "绑定目录" } else { "Bound folder" },
                                Some(if bot_path.is_empty() {
                                    if zh { "全局跨项目工作区" } else { "Global scope" }.to_owned()
                                } else {
                                    bot_path.clone()
                                }),
                                neutral_badge(theme, "Local"),
                            )),
                        )
                }
                BotDrawerTab::Brain => {
                    let set_acc_cb = Rc::clone(&callbacks.on_set_access);
                    let ring = pal.focus_ring;
                    view()
                        .w_full()
                        .flex_col()
                        .gap(px(14.0))
                        .child(
                            settings_section_card(
                                theme,
                                if zh {
                                    "默认执行引擎与思考力度"
                                } else {
                                    "Default Engine, Model & Effort"
                                },
                                Some(
                                    if zh {
                                        "复用统一三合一选择器，所有可用模型与思考力度由 Core 动态驱动。"
                                    } else {
                                        "Unified 3-in-1 selector populated dynamically by Peer Core."
                                    }
                                    .to_owned(),
                                ),
                            )
                            .child(settings_row(
                                theme,
                                if zh { "当前引擎配置" } else { "Active runtime" },
                                None,
                                unified_runtime_capsule_trigger(
                                    theme,
                                    strings,
                                    runtime_catalog.clone(),
                                    bot_binding.clone(),
                                    runtime_pop_open,
                                    airspace,
                                    false,
                                ),
                            )),
                        )
                        .child(
                            settings_section_card(
                                theme,
                                if zh { "本地执行权限级别" } else { "Local Access Scope" },
                                None,
                            )
                            .child(choice_strip_on_change(
                                theme,
                                access_sig,
                                vec![
                                    (
                                        WorkspaceAccessLevel::FullAccess,
                                        strings.access_full.to_owned(),
                                    ),
                                    (
                                        WorkspaceAccessLevel::SessionOnly,
                                        strings.access_session.to_owned(),
                                    ),
                                    (
                                        WorkspaceAccessLevel::ReadOnly,
                                        strings.access_readonly.to_owned(),
                                    ),
                                ],
                                Rc::new(move |lvl| set_acc_cb(lvl)),
                            )),
                        )
                        .child(
                            settings_section_card(
                                theme,
                                if zh { "项目专属指令" } else { "Project Instructions" },
                                None,
                            )
                            .child(
                                input()
                                    .w_full()
                                    .min_h(px(90.0))
                                    .p(px(10.0))
                                    .multiline(true)
                                    .rounded(px(RADIUS_CONTROL))
                                    .bg(pal.control_fill)
                                    .text_size(px(FONT_SIZE_BODY))
                                    .text_color(pal.graphite_base)
                                    .placeholder(if zh {
                                        "补充仅作用于此项目的开发约定或测试要求…"
                                    } else {
                                        "Project-specific instructions…"
                                    })
                                    .placeholder_color(pal.graphite_mute)
                                    .caret_color(pal.graphite_base)
                                    .focus_visible(move |s| {
                                        s.outline(px(2.0))
                                            .outline_offset(px(1.0))
                                            .outline_color(ring)
                                    })
                                    .value(move || project_instr_sig.get())
                                    .on_change(move |v: &str| {
                                        project_instr_sig.set(v.to_owned());
                                        dirty.set(true);
                                    })
                                    .label("project-instructions"),
                            ),
                        )
                }
                BotDrawerTab::Memory => {
                    let sw_cb_g = Rc::clone(&callbacks.on_set_memory_switches);
                    let sw_cb_p = Rc::clone(&callbacks.on_set_memory_switches);

                    let mut items_card = settings_section_card(
                        theme,
                        "MEMORY.md & topics/",
                        Some(if zh {
                            format!("已收录 {} 条本地 Markdown 记忆", memory_state.items.len())
                        } else {
                            format!("{} local Markdown memory entries", memory_state.items.len())
                        }),
                    );
                    for mem in &memory_state.items {
                        items_card = items_card.child(
                            view()
                                .w_full()
                                .p(px(10.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(pal.paper_sunken)
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    view()
                                        .w_full()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            text(mem.title.clone())
                                                .text_size(px(FONT_SIZE_META))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.graphite_base),
                                        )
                                        .child(neutral_badge(theme, mem.source_file.clone())),
                                )
                                .child(
                                    text(mem.excerpt.clone())
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .text_color(pal.graphite_soft),
                                ),
                        );
                    }

                    let mut cand_card = settings_section_card(
                        theme,
                        if zh { "待审阅记忆建议" } else { "Pending Memory Suggestions" },
                        None,
                    );
                    if memory_state.candidates.is_empty() {
                        cand_card = cand_card.child(
                            text(if zh {
                                "暂无待审阅的记忆提案。"
                            } else {
                                "No pending memory suggestions."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(pal.graphite_mute),
                        );
                    } else {
                        for cand in &memory_state.candidates {
                            let cid_ok = cand.candidate_id.clone();
                            let cid_no = cand.candidate_id.clone();
                            let res_ok = Rc::clone(&callbacks.on_resolve_candidate);
                            let res_no = Rc::clone(&callbacks.on_resolve_candidate);
                            cand_card = cand_card.child(
                                view()
                                    .w_full()
                                    .p(px(10.0))
                                    .rounded(px(RADIUS_ROW))
                                    .bg(pal.paper_sunken)
                                    .flex_col()
                                    .gap(px(8.0))
                                    .child(
                                        text(cand.summary.clone())
                                            .text_size(px(FONT_SIZE_META))
                                            .text_color(pal.graphite_base),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                text(cand.confidence_label.clone())
                                                    .text_size(px(FONT_SIZE_MICRO))
                                                    .text_color(pal.graphite_fade),
                                            )
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(secondary_button(
                                                        theme,
                                                        if zh { "忽略" } else { "Dismiss" },
                                                        None,
                                                        move || res_no(cid_no.clone(), false),
                                                    ))
                                                    .child(primary_button(
                                                        theme,
                                                        if zh { "确认采纳" } else { "Accept" },
                                                        Some(PeerIconName::Check),
                                                        move || res_ok(cid_ok.clone(), true),
                                                    )),
                                            ),
                                    ),
                            );
                        }
                    }

                    view()
                        .w_full()
                        .flex_col()
                        .gap(px(14.0))
                        .child(
                            settings_section_card(
                                theme,
                                if zh { "记忆读写开关" } else { "Memory Switches" },
                                None,
                            )
                            .child(settings_row(
                                theme,
                                if zh { "启用全局记忆" } else { "Global memory" },
                                None,
                                frost_switch_on_change(
                                    theme,
                                    global_mem_sig,
                                    if zh { "启用" } else { "On" },
                                    Rc::new(move |next_g| {
                                        sw_cb_g(next_g, proj_mem_sig.get_untracked());
                                    }),
                                ),
                            ))
                            .child(settings_row(
                                theme,
                                if zh { "启用项目记忆" } else { "Project memory" },
                                None,
                                frost_switch_on_change(
                                    theme,
                                    proj_mem_sig,
                                    if zh { "启用" } else { "On" },
                                    Rc::new(move |next_p| {
                                        sw_cb_p(global_mem_sig.get_untracked(), next_p);
                                    }),
                                ),
                            )),
                        )
                        .child(items_card)
                        .child(cand_card)
                }
                BotDrawerTab::Rules => {
                    let mut card = settings_section_card(
                        theme,
                        if zh { "长期授权规则" } else { "Standing Approval Rules" },
                        None,
                    );
                    if approval_rules.is_empty() {
                        card = card.child(
                            text(if zh {
                                "当前机器人无长期放行规则。"
                            } else {
                                "No standing rules for this bot."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(pal.graphite_mute),
                        );
                    } else {
                        for r in &approval_rules {
                            let rid = r.rule_id.clone();
                            let rev = Rc::clone(&callbacks.on_revoke_rule);
                            card = card.child(settings_row(
                                theme,
                                r.capability.clone(),
                                Some(format!("{} · {}", r.scope_label, r.decision)),
                                secondary_button(
                                    theme,
                                    if zh { "吊销" } else { "Revoke" },
                                    Some(PeerIconName::Trash),
                                    move || rev(rid.clone()),
                                ),
                            ));
                        }
                    }
                    card
                }
                BotDrawerTab::History => {
                    let active_cnt = projection
                        .as_ref()
                        .map(|pr| pr.active_items().len())
                        .unwrap_or(0);
                    let archived_cnt = projection
                        .as_ref()
                        .map(ProjectionSnapshot::archived_count)
                        .unwrap_or(0);
                    let new_conv = Rc::clone(&callbacks.on_new_conversation);
                    settings_section_card(
                        theme,
                        if zh { "任务书与对话历史" } else { "Matters & History" },
                        None,
                    )
                    .child(settings_row(
                        theme,
                        if zh { "活跃任务书" } else { "Active matters" },
                        None,
                        neutral_badge(theme, active_cnt.to_string()),
                    ))
                    .child(settings_row(
                        theme,
                        if zh { "已归档任务书" } else { "Archived matters" },
                        None,
                        neutral_badge(theme, archived_cnt.to_string()),
                    ))
                    .child(settings_row(
                        theme,
                        if zh { "开启新话题对话" } else { "Start fresh conversation" },
                        None,
                        secondary_button(
                            theme,
                            if zh { "新开对话" } else { "New chat" },
                            Some(PeerIconName::MessageSquarePlus),
                            move || new_conv(),
                        ),
                    ))
                }
            }
        })));

    let rt_commit = Rc::clone(&callbacks.on_switch_runtime);
    let rt_popover = when(
        move || runtime_pop_open.get(),
        move || {
            unified_runtime_popover_overlay(
                theme,
                strings,
                rt_cat_pop.clone(),
                rt_bind_pop.clone(),
                runtime_pop_open,
                airspace,
                Rc::clone(&rt_commit),
            )
        },
    );

    overlay()
        .bind_motion(&presence.animation)
        .pointer_events(move || presence.pointer())
        .accessibility_elements_hidden(move || !presence.interactive.get())
        .w_full()
        .h_full()
        .child(
            view()
                .absolute()
                .inset_0()
                .bg(p.modal_scrim)
                .on_press(move || close_backdrop()),
        )
        .child(
            view()
                .absolute()
                .top(px(SHELL_PADDING))
                .right(px(SHELL_PADDING))
                .bottom(px(SHELL_PADDING))
                .child(drawer_card),
        )
        .child(rt_popover)
        .into_element()
}
