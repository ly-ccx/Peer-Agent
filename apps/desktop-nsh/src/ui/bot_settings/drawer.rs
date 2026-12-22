//! `BotSettingsTab` Frost v2 slide-over paper-card drawer (`460pt` wide, zero horizontal
//! divider lines, zero bare transparent blocks, inline autosave,
//! coordinated with `OverlayAirspaceCoordinator` via `OVERLAY_BOT_DRAWER`):
//! 1. 概况与身份 (`CatAvatarWorkshop`, display name, role description, workspace path);
//! 2. 大脑与能力 (Unified Wave 2 3-in-1 Engine/Model/Effort selector, access scope, instructions);
//! 3. 记忆 (Global/Project switches, `MEMORY.md` & `topics/` list, Pending Review Suggestions);
//! 4. 规则与权限 (Bot-scoped standing rules & revoke);
//! 5. 任务与历史 (Active matters summary & quick actions).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{AnyElement, overlay, scroll},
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
            frost_switch_on_change, icon_button, neutral_badge, popover_card, primary_button,
            recessed_input_with_blur, secondary_button, segmented_control, settings_row,
            settings_section_card,
        },
        i18n::{Locale, UiStrings},
        icons::PeerIconName,
        theme::{
            BOT_DRAWER_WIDTH, FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme,
            RADIUS_PANEL, RADIUS_ROW, SHELL_PADDING,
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

type SaveProfile =
    Rc<dyn Fn(Option<String>, Option<BotAvatarModel>, Option<String>, std::time::Instant)>;

/// Callback bundle connecting the Bot Settings Drawer to `shell.rs` and `RuntimeBridge`.
#[derive(Clone)]
pub struct BotDrawerCallbacks {
    pub on_close: Rc<dyn Fn()>,
    pub on_save_profile: SaveProfile,
    pub on_instructions: Rc<dyn Fn()>,
    pub on_tools: Rc<dyn Fn(bool)>,
    pub on_switch_runtime: Rc<dyn Fn(RuntimeBinding, std::time::Instant)>,
    pub on_set_access: Rc<dyn Fn(WorkspaceAccessLevel)>,
    pub on_set_memory_switches: Rc<dyn Fn(bool, bool)>,
    pub on_resolve_candidate: Rc<dyn Fn(String, bool)>,
    pub on_revoke_rule: Rc<dyn Fn(String)>,
    pub on_new_conversation: Rc<dyn Fn()>,
}

/// Renders the Frost v2 paper-card Bot Settings Drawer overlay with live edits.
#[allow(clippy::too_many_arguments)]
pub fn bot_settings_drawer_overlay(
    presence: crate::ui::motion::Presence,
    theme: Signal<FrostTheme>,
    locale: Locale,
    bot: BotListItem,
    custom_avatar_url: Option<String>,
    runtime_catalog: RuntimeCatalogState,
    access_level: WorkspaceAccessLevel,
    memory_state: BotMemoryState,
    approval_rules: Vec<VaultApprovalRuleItem>,
    projection: Option<ProjectionSnapshot>,
    tab_sig: Signal<usize>,
    airspace: OverlayAirspaceCoordinator,
    callbacks: BotDrawerCallbacks,
) -> AnyElement {
    let zh = locale.is_zh();
    let strings = UiStrings::for_locale(locale);

    let name_sig = signal(bot.display_name().to_owned());
    let surface = use_context::<crate::ui::shell_wave4::SurfaceState>();
    let ws = bot.workspace_id.clone();
    let global = bot.is_global();
    let send = use_context::<crate::ui::shell_wave4::SettingsDispatch>();
    let ws_bind = ws.clone();
    let default_binding = bot.profile.runtime_binding.clone();
    let ws_runtime = ws.clone();
    let ws_memory = ws.clone();
    let ws_path = ws.clone();
    let spec_sig = signal(bot.avatar_spec());
    let custom_img_sig = signal(custom_avatar_url);
    let ws_access = ws.clone();
    let global_mem_sig = signal(memory_state.global_memory_enabled);
    let proj_mem_sig = signal(memory_state.project_memory_enabled);
    let runtime_anchor = signal(nsh_core::element::element_ref());
    let runtime_pop_open = signal(false);
    let pending = signal(None::<std::time::Instant>);
    let runtime_edit = signal(None::<(std::time::Instant, RuntimeBinding)>);
    let unsaved = signal(false);
    let profile_key = (ws.clone(), false);
    let runtime_key = (ws.clone(), true);
    effect(move || {
        if let Some(s) = surface {
            let (profile, runtime) = s.0.with(|s| {
                (
                    s.profile_results.get(&profile_key).copied(),
                    s.profile_results.get(&runtime_key).copied(),
                )
            });
            if let Some((edit, saved)) = profile
                && pending.get_untracked() == Some(edit)
            {
                pending.set(None);
                unsaved.set(!saved);
            }
            if let Some((edit, saved)) = runtime
                && runtime_edit.with_untracked(|v| v.as_ref().is_some_and(|(rev, _)| *rev == edit))
            {
                runtime_edit.set(None);
                unsaved.set(!saved);
            }
        }
    });
    let ws_img = ws.clone();
    effect(move || {
        if let Some(s) = surface
            && let Some(url) = s.0.with(|s| s.custom_avatars.get(&ws_img).cloned())
            && custom_img_sig.with_untracked(|v| v.is_some())
        {
            custom_img_sig.set(Some(url));
        }
    });

    let bot_binding = computed(move || {
        if let Some((_, binding)) = runtime_edit.get() {
            return Some(binding);
        }
        surface
            .and_then(|s| {
                s.0.with(|s| {
                    s.bots
                        .iter()
                        .find(|b| b.workspace_id == ws_runtime)
                        .map(|b| b.profile.runtime_binding.clone())
                })
            })
            .unwrap_or_else(|| default_binding.clone())
    });
    let path = computed(move || {
        surface
            .and_then(|s| {
                s.0.with(|s| {
                    s.bots
                        .iter()
                        .find(|b| b.workspace_id == ws_path)
                        .map(|b| b.path.clone())
                })
            })
            .unwrap_or_default()
    });
    let access = computed(move || {
        surface
            .and_then(|s| s.0.with(|s| s.access_policies.get(&ws_access).copied()))
            .unwrap_or(access_level)
    });
    let memory_id = ws_memory.clone();
    let memory = computed(move || {
        surface.and_then(|s| s.0.with(|s| s.bot_memories.get(&memory_id).cloned()))
    });
    let rules = computed(move || {
        surface
            .map(|s| s.0.with(|s| s.security_state.approval_rules.clone()))
            .unwrap_or_else(|| approval_rules.clone())
    });
    let dirty_name = signal(false);
    let name_version = signal(0u64);
    let save_name = {
        let cb = callbacks.on_save_profile.clone();
        Rc::new(move || {
            if !dirty_name.get_untracked() {
                return;
            }
            let name = name_sig.get_untracked().trim().to_owned();
            if name.is_empty() {
                unsaved.set(true);
                return;
            }
            dirty_name.set(false);
            let edit = std::time::Instant::now();
            pending.set(Some(edit));
            unsaved.set(false);
            cb(Some(name), None, None, edit);
        })
    };
    let flush_tab = save_name.clone();
    effect(move || {
        if tab_sig.get() != BotDrawerTab::Overview.to_index() {
            flush_tab();
        }
    });

    let save_profile_action = {
        let cb = Rc::clone(&callbacks.on_save_profile);
        Rc::new(move || {
            let sp = spec_sig.get_untracked();
            let model = if let Some(img_ref) = custom_img_sig.get_untracked() {
                BotAvatarModel::Image { image_ref: img_ref }
            } else {
                sp.to_model()
            };
            let edit = std::time::Instant::now();
            pending.set(Some(edit));
            unsaved.set(false);
            cb(
                None,
                Some(model),
                custom_img_sig
                    .get_untracked()
                    .filter(|v| !v.starts_with("data:")),
                edit,
            );
        })
    };

    let close_x = {
        let on_close = callbacks.on_close.clone();
        let save = save_name.clone();
        Rc::new(move || {
            save();
            on_close();
        })
    };
    let close_backdrop = close_x.clone();
    let rt_cat_pop = runtime_catalog.clone();
    let rt_bind_pop = bot_binding;

    let error = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let header = view()
        .w_full()
        .h(px(44.))
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .gap(px(5.))
        .child(
            text(if zh {
                "机器人设置"
            } else {
                "Bot Settings"
            })
            .text_size(px(FONT_SIZE_BODY))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(move || theme.get().palette().graphite_base),
        )
        .child(
            text(move || format!("· {}", name_sig.get()))
                .text_size(px(FONT_SIZE_BODY))
                .text_color(move || theme.get().palette().graphite_base)
                .min_w_0()
                .flex_1()
                .truncate(),
        )
        .child(dynamic(move || {
            let p = theme.get().palette();
            if unsaved.get() {
                view().child(
                    text(if zh { "未保存" } else { "Not saved" })
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.state_warn),
                )
            } else if pending.get().is_some() || runtime_edit.get().is_some() {
                view().child(
                    text(if zh { "保存中…" } else { "Saving…" })
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                )
            } else {
                view()
            }
        }))
        .child(icon_button(
            theme,
            PeerIconName::Close,
            14.0,
            30.0,
            if zh { "关闭抽屉" } else { "Close drawer" },
            || false,
            move || close_x(),
        ));
    let drawer_card = popover_card(theme).bg(move||theme.get().palette().paper_raised.opacity(0.96))
        .test_id("bot-drawer")
        .w(px(BOT_DRAWER_WIDTH))
        .h_full()
        .rounded(px(RADIUS_PANEL)).border_curve(crate::ui::theme::CURVE)
        .px(px(16.0)).pb(px(14.0))
        .flex_col()
        .gap(px(10.0))
        .child(header)
        .child(when(move ||error.is_some_and(|f| f.error.get().is_some()),
            move ||crate::ui::shell_wave4::feedback(theme,zh)))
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
                    let mut preview=bot.clone();
                    preview.profile.runtime_binding=bot_binding.get();
                    let (kind,manifest)=preview.effective_runtime();
                    let debounce=save_name.clone();let blur=save_name.clone();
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
                            kind.map(str::to_owned),
                            manifest.map(str::to_owned),
                            Rc::new(move |_| {
                                save_auto();
                            }),
                            Rc::new(move |_| {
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
                                view().w(px(230.0)).child(recessed_input_with_blur(
                                    theme,
                                    move || name_sig.get(),
                                    "Bot name",
                                    "bot-display-name",
                                    move |v| {
                                        name_sig.set(v.to_owned());
                                        dirty_name.set(true);
                                        let revision=name_version.get_untracked().wrapping_add(1);
                                        name_version.set(revision);
                                        let save=debounce.clone();
                                        let _debounced=spawn(async move{
                                            nsh_core::element::timer(std::time::Duration::from_millis(350)).await;
                                            if name_version.try_get()==Some(revision){save();}
                                        });
                                    },move ||blur(),
                                )),
                            ))
                            .child(settings_row(theme,if zh{"绑定目录"}else{"Bound folder"},Some(if global{if zh{"跨项目工作区"}else{"Global workspace"}.to_owned()}else{path.get()}),
                                if global{view()}else{
                                    let dispatch=send.clone();let id=ws_bind.clone();
                                    secondary_button(theme,if zh{"更改目录"}else{"Change folder"},Some(PeerIconName::FolderOpen),move||{
                                        let dispatch=dispatch.clone();let id=id.clone();
                                        let _task=spawn(async move{
                                            if let Ok(Some(paths))=pick_paths(nsh_core::file_dialog::OpenDialog::folders()).await && let Some(path)=paths.first() && let Some(cb)=dispatch{(cb.0)(crate::state::AppCommand::RebindFolder(id,path.to_string_lossy().into_owned()))}
                                        });
                                    })
                                })))
                }
                BotDrawerTab::Brain => {
                    let set_acc_cb = Rc::clone(&callbacks.on_set_access);
                    let open=callbacks.on_instructions.clone();let caps=callbacks.on_tools.clone();let auto=callbacks.on_tools.clone();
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
                                        "设置这个机器人的默认引擎、模型和思考力度。"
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
                                    bot_binding,
runtime_anchor,
                                    runtime_pop_open,
                                    airspace,
                                    false,None,
                                ),
                            )),
                        )
                        .child(
                            settings_section_card(
                                theme,
                                if zh { "本地执行权限级别" } else { "Local Access Scope" },
                                None,
                            )
                            .child(crate::ui::composer::worktree_pill::access_scope_trigger(theme,strings,access.get(),set_acc_cb,airspace,false)),
                        )
                        .child(settings_section_card(theme,if zh{"指示与工具"}else{"Instructions and tools"},None)
                            .child(settings_row(theme,if zh{"全局工作指示"}else{"Global instructions"},Some(if zh{"适用于所有机器人"}else{"Applies to all bots"}.into()),secondary_button(theme,if zh{"编辑"}else{"Edit"},None,move||open())))
                            .child(settings_row(theme,if zh{"技能与 MCP 服务"}else{"Skills & MCP"},None,secondary_button(theme,if zh{"管理"}else{"Manage"},None,move||caps(false))))
                            .child(settings_row(theme,if zh{"自动化与守望"}else{"Automations"},None,secondary_button(theme,if zh{"查看"}else{"View"},None,move||auto(true)))))
                }
                BotDrawerTab::Memory => {
                    let updated=memory.get();
                    let memory_state=updated.as_ref().unwrap_or(&memory_state);
                    global_mem_sig.set(memory_state.global_memory_enabled);
                    proj_mem_sig.set(memory_state.project_memory_enabled);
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
                                        .child(crate::ui::controls::confirm_removal(theme,zh,false,crate::state::AppCommand::ForgetMemory(ws_memory.clone(),mem.id.clone()))),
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
                    let approval_rules=rules.get();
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

    let commit = callbacks.on_switch_runtime;
    let rt_commit: Rc<dyn Fn(RuntimeBinding)> = Rc::new(move |binding| {
        let edit = std::time::Instant::now();
        runtime_edit.set(Some((edit, binding.clone())));
        unsaved.set(false);
        commit(binding, edit);
    });
    let picker_motion = crate::ui::motion::Presence::popover(move || runtime_pop_open.get());
    let rt_popover = when(
        move || picker_motion.mounted.get(),
        move || {
            unified_runtime_popover_overlay(
                picker_motion,
                theme,
                strings,
                rt_cat_pop.clone(),
                rt_bind_pop,
                runtime_anchor,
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
                .bg(move || theme.get().palette().modal_scrim)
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
