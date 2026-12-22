//! `AutomationCenter` (`AutomationCenter.tsx` 1:1):
//! - Scheduled routines & read-only watches list in Frost v2 `raised_section_card` rows;
//! - Create/Edit form (name, cadence/cron, bound workspace, timezone, instruction);
//! - Pause / Resume & Run Now actions;
//! - Recent Runs history & Bot-Proposed Automation Approvals (`批准启用` / `拒绝`).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{AnyElement, overlay, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{AutomationCenterState, AutomationRoutineItem, BotListItem},
    ui::{
        controls::{
            icon_button, neutral_badge, popover_card, primary_button, raised_section_card,
            recessed_input, secondary_button, segmented_control, settings_row,
            settings_section_card, status_dot,
        },
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostTheme,
            RADIUS_PANEL, RADIUS_ROW, StatusTone,
        },
    },
};

/// Callback bundle connecting [`automation_center_overlay`] to `shell.rs` and `RuntimeBridge`.
#[derive(Clone)]
pub struct AutomationCallbacks {
    pub on_close: Rc<dyn Fn()>,
    pub on_create: Rc<dyn Fn(AutomationRoutineItem)>,
    pub on_toggle_paused: Rc<dyn Fn(String, bool)>,
    pub on_run_now: Rc<dyn Fn(String)>,
    pub on_decide_proposal: Rc<dyn Fn(String, bool)>,
}

/// Renders the Frost v2 `AutomationCenter` modal overlay.
pub fn automation_center_overlay(
    presence: crate::ui::motion::Presence,
    theme: Signal<FrostTheme>,
    zh: bool,
    state: AutomationCenterState,
    bots: Vec<BotListItem>,
    callbacks: AutomationCallbacks,
) -> AnyElement {
    let p = theme.get().palette();
    let tab_sig = signal(0usize); // 0 = Routines & Watches, 1 = Recent Runs, 2 = Proposals
    let show_create = signal(false);
    let title_sig = signal(String::new());

    let cron_sig = signal("0 9 * * *".to_owned());
    let tz_sig = signal(iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into()));
    let prompt_sig = signal(String::new());
    let ws_idx_sig = signal(0usize);

    let close_bg = Rc::clone(&callbacks.on_close);
    let close_x = Rc::clone(&callbacks.on_close);
    let create_cb = Rc::clone(&callbacks.on_create);

    let submitted = signal(None::<(std::time::Instant, String, String)>);
    let initial_counts = state.clone();
    let bots_for_create = bots.clone();
    let surface = use_context::<crate::ui::shell_wave4::SurfaceState>();
    effect(move || {
        if let Some((start, title, prompt)) = submitted.get()
            && let Some(s) = surface
            && s.0
                .with(|s| s.automation_created.is_some_and(|t| t >= start))
        {
            if title == title_sig.get_untracked() && prompt == prompt_sig.get_untracked() {
                title_sig.set(String::new());
                prompt_sig.set(String::new());
                show_create.set(false);
            }
            submitted.set(None);
        }
    });
    let modal_card = popover_card(theme)
        .w(move||px(760_f32.min(nsh_core::element::window().width.0-32.))).h(move||px(680_f32.min(nsh_core::element::window().height.0-36.)))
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
                            text(if zh { "自动化与守望中心" } else { "Automation Center" })
                                .text_size(px(FONT_SIZE_TITLE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(
                            text(if zh {
                                "管理例行定时任务、只读守望、最近运行回执以及机器人提议的自动化审批。"
                            } else {
                                "Manage scheduled routines, read-only watches, run logs, and bot proposals."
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
                        .child(primary_button(
                            theme,
                            if zh { "新建自动化" } else { "New automation" },
                            Some(PeerIconName::Plus),
                            move || show_create.update(|v| *v = !*v),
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
        .child(crate::ui::shell_wave4::feedback(theme,zh))
        // Optional inline create form
        .child(dynamic(move || {
            if !show_create.get() {
                return view();
            }
            let cb = Rc::clone(&create_cb);
            let bots_snap = bots_for_create.clone();
            let ws_opts: Vec<(usize, String)> = bots_snap
                .iter()

                .enumerate()
                .map(|(i, b)| (i, b.display_name().to_owned()))
                .collect();

            settings_section_card(
                theme,
                if zh { "新建例行任务" } else { "Create Routine" },
                None,
            )
            .child(settings_row(
                theme,
                if zh { "任务名称" } else { "Title" },
                None,
                view().w(px(360.0)).child(recessed_input(
                    theme,
                    move || title_sig.get(),
                    if zh { "例如：每日 PR 门禁守望" } else { "e.g. Daily PR Watch" },
                    "automation-title",
                    move |v| title_sig.set(v.to_owned()),
                )),
            ))
            .child(settings_row(
                theme,
                if zh { "调度周期与时区" } else { "Schedule & Timezone" },
                None,
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(view().w(px(110.0)).child(recessed_input(
                        theme,
                        move || cron_sig.get(),
                        "0 9 * * *",
                        "automation-cron",
                        move |v| cron_sig.set(v.to_owned()),
                    )))
                    .child(view().w(px(120.0)).child(recessed_input(
                        theme,
                        move || tz_sig.get(),
                        "Region/City",
                        "automation-tz",
                        move |v| tz_sig.set(v.to_owned()),
                    ))),
            ))
            .when(!ws_opts.is_empty(), |card| {
                card.child(settings_row(
                    theme,
                    if zh { "绑定工作区" } else { "Bound workspace" },
                    None,
                    crate::ui::native_menu::picker(theme,ws_idx_sig,ws_opts,Rc::new(|_|{})),
                ))
            })
            .child(settings_row(
                theme,
                if zh { "执行指令" } else { "Instruction" },
                None,
                view().w(px(360.0)).child(recessed_input(
                    theme,
                    move || prompt_sig.get(),
                    if zh { "检查目标分支状态并在异常时汇报…" } else { "Check status and report anomalies…" },
                    "automation-prompt",
                    move |v| prompt_sig.set(v.to_owned()),
                )),
            ))
            .child(
                view()
                    .w_full()
                    .flex_row()
                    .justify_end()
                    .gap(px(8.0))
                    .child(secondary_button(
                        theme,
                        if zh { "取消" } else { "Cancel" },
                        None,
                        move || show_create.set(false),
                    ))
                    .child(primary_button(
                        theme,
                        if zh { "保存并启用" } else { "Save & enable" },
                        Some(PeerIconName::Check),
                        move || {
                            let chosen = bots_snap
                                .get(ws_idx_sig.get_untracked())
                                .or_else(|| bots_snap.first());
                            let raw_title = title_sig.get_untracked();
                            let title = if raw_title.trim().is_empty() {
                                if zh { "新建例行任务".to_owned() } else { "New routine".to_owned() }
                            } else {
                                raw_title.trim().to_owned()
                            };
                            submitted.set(Some((std::time::Instant::now(),raw_title,prompt_sig.get_untracked())));
                            cb(AutomationRoutineItem {
                                id: format!("rt-custom-{}", title.len()),
                                title,
                                kind: "routine".to_owned(),
                                schedule_label:cron_sig.get_untracked(),
                                cron_expr: cron_sig.get_untracked(),
                                timezone: tz_sig.get_untracked(),
                                workspace_id: chosen
                                    .map(|b| b.workspace_id.clone())
                                    .unwrap_or_else(|| "__global__".to_owned()),
                                workspace_name: chosen
                                    .map(|b| b.display_name().to_owned())
                                    .unwrap_or_else(|| "Peer".to_owned()),
                                prompt: prompt_sig.get_untracked(),
                                paused: false,
                                revision: 0,
                                last_run_status: Some("scheduled".to_owned()),
                                next_run_label: Some("待首次触发".to_owned()),
                            });

                        },
                    )),
            )
        }))
        // Borderless tabs
        .child(dynamic(move || {
            let counts=|state:&AutomationCenterState| (state.routines.len(),state.runs.len(),state.proposals.len());
            let (routines,runs,proposals)=surface.map(|s|s.0.with(|s|counts(&s.automations))).unwrap_or_else(||counts(&initial_counts));
            segmented_control(theme,tab_sig,vec![
                (0usize, if zh { format!("例行与守望 ({routines})") } else { format!("Routines ({routines})") }),
                (1usize, if zh { format!("运行记录 ({runs})") } else { format!("Runs ({runs})") }),
                (2usize, if zh { format!("待审提议 ({proposals})") } else { format!("Proposals ({proposals})") }),
            ])
        }))
        // Tab body
        .child(scroll().flex_1().w_full().child(dynamic(move || {
            let pal = theme.get().palette();
            let latest=surface.map(|s|s.0.with(|s|s.automations.clone()));
            let state=latest.as_ref().unwrap_or(&state);
            match tab_sig.get() {
                1 => {
                    let mut col = view().w_full().flex_col().gap(px(10.0));
                    if state.runs.is_empty(){col=col.child(text(if zh{"暂无运行记录"}else{"No runs yet"}).text_color(pal.graphite_soft));}
                    for run in &state.runs {
                        let tone=StatusTone::from_status(&run.status);
                        col = col.child(
                            raised_section_card(theme)
                                .w_full()
                                .p(px(14.0))
                                .flex_col()
                                .gap(px(6.0))
                                .child(
                                    view()
                                        .w_full()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(status_dot(tone, 7.0, None, pal))
                                                .child(
                                                    text(run.routine_title.clone())
                                                        .text_size(px(FONT_SIZE_BODY))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.graphite_base),
                                                ),
                                        )
                                        .child(neutral_badge(
                                            theme,
                                            format!("{} · {}", crate::local_time::date_time(&run.started_at), run.duration_label),
                                        )),
                                )
                                .child(
                                    text(run.summary.clone())
                                        .text_size(px(FONT_SIZE_META))
                                        .text_color(pal.graphite_soft),
                                ),
                        );
                    }
                    col
                }
                2 => {
                    if state.proposals.is_empty() {
                        return raised_section_card(theme).w_full().p(px(18.0)).child(
                            text(if zh {
                                "当前没有待审批的自动化提议。"
                            } else {
                                "No pending bot automation proposals."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(pal.graphite_mute),
                        );
                    }
                    let mut col = view().w_full().flex_col().gap(px(10.0));
                    for prop in &state.proposals {
                        let pid_ok = prop.proposal_id.clone();
                        let pid_no = prop.proposal_id.clone();
                        let dec_ok = Rc::clone(&callbacks.on_decide_proposal);
                        let dec_no = Rc::clone(&callbacks.on_decide_proposal);

                        col = col.child(
                            raised_section_card(theme)
                                .w_full()
                                .p(px(16.0))
                                .flex_col()
                                .gap(px(10.0))
                                .child(
                                    view()
                                        .w_full()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(peer_icon(
                                                    PeerIconName::Repeat,
                                                    14.0,
                                                    pal.graphite_soft,
                                                ))
                                                .child(
                                                    text(prop.title.clone())
                                                        .text_size(px(FONT_SIZE_BODY))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(pal.graphite_base),
                                                ),
                                        )
                                        .child(neutral_badge(
                                            theme,
                                            format!("{} · {}", prop.schedule_label, prop.timezone),
                                        )),
                                )
                                .child(
                                    text(format!("{} 提议：{}", prop.bot_name, prop.rationale))
                                        .text_size(px(FONT_SIZE_META))
                                        .text_color(pal.graphite_soft),
                                )
                                .child(
                                    view()
                                        .w_full()
                                        .flex_row()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(8.0))
                                        .child(secondary_button(
                                            theme,
                                            if zh { "拒绝提议" } else { "Reject" },
                                            Some(PeerIconName::Close),
                                            move || dec_no(pid_no.clone(), false),
                                        ))
                                        .child(primary_button(
                                            theme,
                                            if zh { "批准启用" } else { "Approve" },
                                            Some(PeerIconName::Check),
                                            move || dec_ok(pid_ok.clone(), true),
                                        )),
                                ),
                        );
                    }
                    col
                }
                _ => {
                    let mut col = view().w_full().flex_col().gap(px(10.0));
                    if state.routines.is_empty(){col=col.child(text(if zh{"暂无自动化，点击「新建自动化」设置时间与执行机器人。"}else{"Create a routine to schedule work."}).text_color(pal.graphite_soft));}
                    for rt in &state.routines {
                        let rid_pause = rt.id.clone();
                        let rid_run = rt.id.clone();
                        let next_paused = !rt.paused;
                        let pause_cb = Rc::clone(&callbacks.on_toggle_paused);
                        let run_cb = Rc::clone(&callbacks.on_run_now);
                        let tone = if rt.paused {
                            StatusTone::Idle
                        } else {
                            StatusTone::Success
                        };

                        col = col.child(
                            raised_section_card(theme)
                                .w_full()
                                .p(px(14.0))
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    view()
                                        .w_full()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(10.0))
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(8.0))
                                                .min_w_0()
                                                .flex_1()
                                                .child(status_dot(tone, 7.0, None, pal))
                                                .child(
                                                    text(rt.title.clone())
                                                        .text_size(px(FONT_SIZE_BODY))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .truncate()
                                                        .text_color(pal.graphite_base),
                                                )
                                                .child(neutral_badge(
                                                    theme,
                                                    if rt.kind == "watch" {
                                                        if zh { "只读守望" } else { "Watch" }
                                                    } else if zh {
                                                        "例行任务"
                                                    } else {
                                                        "Routine"
                                                    },
                                                )),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(6.0))
                                                .flex_shrink_0()
                                                .child(secondary_button(
                                                    theme,
                                                    if rt.paused {
                                                        if zh { "恢复" } else { "Resume" }
                                                    } else if zh {
                                                        "暂停"
                                                    } else {
                                                        "Pause"
                                                    },
                                                    Some(if rt.paused {
                                                        PeerIconName::Play
                                                    } else {
                                                        PeerIconName::Pause
                                                    }),
                                                    move || pause_cb(rid_pause.clone(), next_paused),
                                                ))
                                                .child(primary_button(
                                                    theme,
                                                    if zh { "立即运行" } else { "Run now" },
                                                    Some(PeerIconName::Play),
                                                    move || run_cb(rid_run.clone()),
                                                )).child(crate::ui::controls::confirm_removal(theme,zh,false,crate::state::AppCommand::DeleteAutomation(rt.id.clone(),rt.revision))),
                                        ),
                                )
                                .child(
                                    text(rt.prompt.clone())
                                        .text_size(px(FONT_SIZE_META))
                                        .text_color(pal.graphite_soft),
                                )
                                .child(
                                    view()
                                        .w_full()
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .rounded(px(RADIUS_ROW))
                                        .bg(pal.paper_sunken)
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            text(format!(
                                                "{} · {} · {}",
                                                rt.schedule_label,
                                                rt.timezone,
                                                rt.workspace_name
                                            ))
                                            .text_size(px(FONT_SIZE_MICRO))
                                            .text_color(pal.graphite_fade),
                                        )
                                        .when_some(rt.next_run_label.clone(), |r, nxt| {
                                            r.child(
                                                text(crate::local_time::date_time(&nxt))
                                                    .text_size(px(FONT_SIZE_MICRO))
                                                    .text_color(pal.graphite_soft),
                                            )
                                        }),
                                ),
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
