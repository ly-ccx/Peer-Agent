use super::*;
#[cfg(test)]
mod detail_tests;
#[cfg(feature = "local-acceptance")]
mod images;
mod session_stop;
mod submission;
use crate::{
    rpc::{MatterDetailSnapshot, MatterRunItem},
    state::{
        AppCommand, RuntimeBridge,
        matter_input::{Draft, Mode, Target, WorkerReply},
    },
    ui::{
        composer::{ime::ImeCompositionGuard, now_ms, queue_strip::EditorGuard},
        controls::{icon_button, secondary_button},
        i18n::Locale,
        icons::PeerIconName as Icon,
    },
};
use nsh_core::{
    element::{input, scroll},
    geometry::px,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, rc::Rc, sync::Arc};
use submission::WorkerEditor;

use super::task_workspace::live_status;

#[derive(Clone, Copy)]
struct Drafts(Signal<BTreeMap<String, Draft>>);
pub(crate) fn provide() {
    provide_context(Drafts(signal(BTreeMap::new())));
}
#[cfg(test)]
pub(super) fn observe_drafts(observe: impl Fn(&Draft) + 'static) {
    let drafts = use_context::<Drafts>().unwrap().0;
    effect(move || drafts.with(|rows| rows.values().for_each(&observe)));
}
pub(super) fn key(d: &MatterDetailSnapshot, run: Option<&MatterRunItem>) -> String {
    json!([
        d.workspace_id,
        d.matter_id,
        run.map(|r| (&r.session_id, r.follow_up_epoch, &r.run_id))
    ])
    .to_string()
}
pub(super) fn worker_key(ws: &str, key: String) -> String {
    let registration = use_context::<crate::ui::runtime_fields::RuntimeFields>().and_then(|f| {
        f.live.with_untracked(|s| {
            s.bots
                .iter()
                .find(|b| b.workspace_id == ws)?
                .profile
                .registration_id
                .clone()
        })
    });
    json!([registration, key]).to_string()
}

pub(super) fn quote(k: String, body: String) -> impl Fn() {
    let target = use_context::<Drafts>();
    move || {
        if let Some(drafts) = target {
            drafts.0.update(|all| {
                let d = all.entry(k.clone()).or_insert_with(|| Draft {
                    mode: Mode::Bot,
                    ..Default::default()
                });
                if !d.pending {
                    d.expanded = true;
                    d.edit(format!("> {}\n{}", body.replace('\n', "\n> "), d.text));
                }
            });
        }
    }
}
pub(crate) fn draft_rerun(
    d: &MatterDetailSnapshot,
    run: Option<&MatterRunItem>,
    strings: UiStrings,
) -> impl Fn() + use<> {
    let mut k = key(d, run);
    let detail = run.is_none();
    if !detail {
        k = worker_key(&d.workspace_id, k);
    }
    let target = use_context::<Drafts>();
    move || {
        if let Some(drafts) = target {
            drafts.0.update(|all| {
                let draft = all.entry(k.clone()).or_default();
                if !draft.pending {
                    let request = strings.draft_rerun_prompt;
                    if draft.text.is_empty() || draft.mode == Mode::Bot {
                        draft.mode = Mode::Bot;
                        draft.expanded = true;
                        if detail && draft.text.is_empty() {
                            draft.edit(request.into());
                        } else if !draft.text.contains(request) {
                            draft.edit(format!("{}\n{}", request, draft.text));
                        }
                    }
                }
            });
        }
    }
}
pub(super) fn composer(
    theme: Signal<FrostTheme>,
    d: &MatterDetailSnapshot,
    task: Option<(&MatterRunItem, Signal<Value>, Memo<live_status::Status>)>,
    detail_controls: Option<(String, View)>,
) -> View {
    let p = theme.get().palette();
    let drafts = use_context::<Drafts>()
        .unwrap_or_else(|| Drafts(signal(BTreeMap::new())))
        .0;
    let editor_key = key(d, task.map(|v| v.0));
    let ws = d.workspace_id.clone();
    let readable = crate::ui::drafts::visible(&ws);
    let k = if task.is_some() {
        worker_key(&ws, editor_key.clone())
    } else {
        editor_key.clone()
    };
    let mid = d.matter_id.clone();
    let revision = d.revision;
    let bridge = use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
    let session = task.map(|v| v.1);
    let initial = Draft {
        mode: if session.is_some() {
            Mode::Worker
        } else {
            Mode::Bot
        },
        expanded: true,
        ..Default::default()
    };
    let zh = bridge.snapshot().locale.starts_with("zh");
    let worker_editor = WorkerEditor::mount(drafts, k.clone(), initial.clone(), zh);
    let instance = worker_editor.instance;
    let worker_target = task.map(|(r, _, _)| Target {
        workspace: ws.clone(),
        session: r.session_id.clone(),
        epoch: r.follow_up_epoch,
        task: Some((mid.clone(), r.run_id.clone())),
    });
    #[cfg(feature = "local-acceptance")]
    if let Some(target) = &worker_target {
        worker_editor.observe(target, &bridge);
    }
    let worker_queue_key = task.map(|(r, _, _)| {
        crate::state::worker_queue::QueueTargetKey::for_matter_worker(&ws, r)
    });
    let ime = signal(ImeCompositionGuard::new());
    let editor_guard = EditorGuard::new();
    let receipt_key = k.clone();
    let read = k.clone();
    let draft = computed(move || {
        drafts.with(|all| all.get(&read).cloned().unwrap_or_else(|| initial.clone()))
    });
    effect(move || {
        draft.with(|_| ());
        if let Some(session) = session {
            session.with(|_| ());
        }
        editor_guard.changed();
    });
    let change = Rc::new(move |mut next: Draft| {
        if next.empty() {
            next.op.clear();
        }
        drafts.update(|map| {
            if next.instance == instance && map.get(&k).is_some_and(|d| d.instance == instance) {
                map.insert(k.clone(), next);
            }
        });
    });
    let change_send = change.clone();
    let b = bridge.clone();
    let w = ws.clone();
    let m = mid.clone();
    let worker_submit = worker_editor.clone();
    let effort_saving = signal(false);

    let send = Rc::new(move || {
        let mut current = draft.get_untracked();
        if (session.is_some() && !readable.get_untracked())
            || current.instance != instance
            || current.pending
            || current.empty()
            || ime.with_untracked(|g| g.is_composing())
            || (matches!(current.mode, Mode::Worker | Mode::Bot) && !current.op.is_empty())
        {
            return;
        }
        let s = session.map(|s| s.get_untracked()).unwrap_or_default();
        if current.mode == Mode::Worker {
            if !effort_saving.get_untracked()
                && let Some(target) = &worker_target
            {
                worker_submit.submit(target, &b, session, ime, zh);
            }
            return;
        }
        if current.mode == Mode::Bot && (revision == 0 || !b.supports_bound_submission()) {
            current.status = crate::state::send_check::unsupported(zh).into();
            change_send(current);
            return;
        }
        if session.is_some() && s.is_null() {
            current.status = "该轮会话暂不可用，草稿已保留".into();
            change_send(current);
            return;
        }
        if current.op.is_empty() {
            current.op = crate::ui::shell::next_op_id("matter-input");
        }
        current.pending = true;
        current.status = "正在提交…".into();
        change_send(current.clone());
        let b = b.clone();
        let w = w.clone();
        let m = m.clone();
        let update = change_send.clone();
        let key = receipt_key.clone();
        let _job = spawn(async move {
            let ok = b
                .matter_submit(
                    current.clone(),
                    w,
                    m,
                    revision,
                    s["coordinationDecision"].clone(),
                )
                .await;
            if let Some(mut now) = drafts.try_get().and_then(|mut all| all.remove(&key))
                && now.instance == instance
                && now.revision == current.revision
                && now.op == current.op
                && now.mode == current.mode
                && now.text == current.text
            {
                now.pending = false;
                if ok && !ime.with_untracked(|g| g.is_composing()) {
                    now.edit(String::new());
                    now.status = if now.mode == Mode::Bot {
                        "已加入队列"
                    } else {
                        "已提交"
                    }
                    .into();
                } else {
                    now.status = if now.mode == Mode::Bot {
                        crate::state::send_check::unknown(zh).into()
                    } else { "提交未确认，草稿已保留".into() };
                }
                update(now);
            }
        });
    });
    let enter = send.clone();
    let mode_change = change.clone();
    let input_change = change.clone();
    if let Some((bot, nav)) = detail_controls {
        let d_has_gate = d.open_gate.is_some();
        let insert = quote(key(d, None), d.display_heading());
        let mode = computed(move || draft.with(|d| d.mode));
        let status = computed(move || draft.with(|d| d.status.clone()));
        let toggle = move || {
            let mut next = draft.get_untracked();
            if !next.pending {
                next.mode = next_mode(next.mode);
                next.op.clear();
                next.status.clear();
                mode_change(next);
            }
        };
        // Center the native line box, keeping timeline controls outside the text column.
        const LINE: f32 = 18.;
        let row = crate::ui::surface_effects::island(theme.get(), crate::ui::theme::RADIUS_SHEET)
            .test_id("detail-comment-row")
            .flex_row()
            .items_center()
            .w_full()
            .gap(px(6.))
            .p(px(8.))
            .child(icon_button(
                theme,
                Icon::Plus,
                15.,
                24.,
                "引用任务书",
                || false,
                insert,
            ))
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(dynamic(move || {
                        let enter = enter.clone();
                        let change = input_change.clone();
                        let composition = worker_editor.clone();
                        let hint = match mode.get() {
                            Mode::Note => "记一条仅自己可见的静默备注…".to_owned(),
                            Mode::Revision => "列出需要追改的内容…".into(),
                            _ => format!("添加评论，或直接指示 {bot} 推进…"),
                        };
                        input()
                            .test_id("detail-comment")
                            .w_full()
                            .line_height(px(LINE))
                            .max_h(px(4. * LINE))
                            .multiline(true)
                            .submit_behavior(SubmitBehavior::Submit)
                            .text_size(px(12.))
                            .text_color(p.graphite_base)
                            .caret_color(p.graphite_base)
                            .placeholder_color(p.graphite_soft)
                            .placeholder(
                                if crate::ui::columns::current().right() < 410. || d_has_gate {
                                    match mode.get() {
                                        Mode::Note => "仅留备注…",
                                        Mode::Revision => "列出追改项…",
                                        _ => "添加评论…",
                                    }
                                    .to_string()
                                } else {
                                    hint.clone()
                                },
                            )
                            .label(hint)
                            .value(move || draft.with(|d| d.text.clone()))
                            .on_composition_change(move |c: &Composition| {
                                composition.composition(c);
                                ime.update(|g| g.on_composition_change(c, now_ms()))
                            })
                            .on_change(move |s: &str| {
                                let mut v = draft.get_untracked();
                                if !v.pending || v.mode == Mode::Bot {
                                    v.edit(s.into());
                                    change(v);
                                }
                            })
                            .on_submit(move |_: &str| {
                                if ime.with_untracked(|g| {
                                    g.should_submit_on_enter(false, false, now_ms())
                                }) {
                                    enter();
                                }
                            })
                    })),
            )
            .child(
                crate::ui::controls::peer_pressable(theme, "评论模式", toggle)
                    .flex_shrink_0()
                    .px(px(6.))
                    .h(px(22.))
                    .rounded(px(crate::ui::theme::RADIUS_CHIP))
                    .bg(p.control_hover)
                    .flex_row()
                    .items_center()
                    .gap(px(3.))
                    .child(
                        text(move || match mode.get() {
                            Mode::Note => "仅留备注",
                            Mode::Revision => "追改清单",
                            _ => "发给 Bot",
                        })
                        .text_color(p.graphite_base)
                        .text_size(px(11.)),
                    )
                    .child(crate::ui::icons::peer_icon(
                        Icon::ChevronDown,
                        10.,
                        p.graphite_soft,
                    )),
            )
            .child(
                crate::ui::controls::peer_pressable(theme, "发送评论", move || send())
                    .flex_shrink_0()
                    .w(px(25.))
                    .h(px(25.))
                    .rounded(px(crate::ui::theme::RADIUS_PILL))
                    .bg(p.graphite_base)
                    .items_center()
                    .justify_center()
                    .hover(|s| s.opacity(0.88))
                    .active(|s| s.opacity(0.78))
                    .child(crate::ui::icons::peer_icon(
                        Icon::ArrowUp,
                        15.,
                        p.paper_sheet,
                    )),
            );
        return view()
            .flex_shrink_0()
            .px(px(14.))
            .pt(px(8.))
            .pb(px(14.))
            .child(nav.self_end().flex_shrink_0())
            .child(dynamic(move || {
                (!status.get().is_empty()).then(|| {
                    text(status.get())
                        .text_size(px(11.))
                        .text_color(p.graphite_soft)
                })
            }))
            .child(row);
    }
    let run = task.map(|(run, session, _)| {
        (
            run.review_key(&ws),
            run.route_key(&ws),
            run.is_read_only,
            session,
        )
    });
    // The press lock is only feedback while waiting for the host. A lost or
    // rejected command must not manufacture a terminal state or lock out retry.
    let stop_action = crate::ui::controls::PeerAsyncAction::new()
        .with_lock_timeout(std::time::Duration::from_secs(10));
    let action_state = stop_action.state;
    let status = task.map(|(_, _, status)| status);
    let stopping = computed(move || {
        status.is_some_and(|s| s.get().stopping) || action_state.with(|state| state.is_locked())
    });
    if let (Some(status), Some(queue_key)) = (status, worker_queue_key.clone()) {
        let reset = stop_action.clone();
        let queue_bridge = bridge.clone();
        let was_active = std::cell::Cell::new(false);
        effect(move || {
            let current = status.get();
            if !current.can_stop {
                reset.reset();
            }
            // The tray stays mounted with the editor. Re-read its committed
            // pause policy once when this run ends, even without a queue delta.
            let active = current.is_active();
            if was_active.replace(active) && !active {
                queue_bridge.hydrate_worker_queue(queue_key.clone());
            }
        });
    }
    let run_status = status;
    let read_only = run.as_ref().is_some_and(|r| r.2);
    let picker = task.map(|(r, session, _)| {
        super::worker_effort::picker(
            theme,
            UiStrings::for_locale(if zh { Locale::ZhCn } else { Locale::En }),
            r.review_key(&ws),
            session,
            super::worker_effort::Availability {
                visible: computed(move || readable.get() && draft.with(|d| d.mode == Mode::Worker)),
                editable: computed(move || {
                    !draft.with(|d| d.pending) && !ime.with(|g| g.is_composing())
                }),
                saving: effort_saving,
            },
            bridge.clone(),
        )
    });
    let availability =
        session_stop::available(status, readable, run.as_ref().map(|r| (r.0.clone(), r.3)));
    let stop_notice = session_stop::notice(
        theme,
        zh,
        availability,
        stopping,
        ws.clone(),
        bridge.clone(),
    );
    let actions = dynamic(move || {
        let is_active = status.is_some_and(|s| s.get().is_active());
        let stop_action = stop_action.clone();
        let stop = draft.with(|v| v.files.is_empty() && show_stop(is_active, &v.text));
        let send = send.clone();
        let b = bridge.clone();
        let key = run.clone();
        let w = ws.clone();
        let m = mid.clone();
        let has_text = draft.with(|v| !v.empty());
        let stop_only = stop;
        let mut actions = view().flex_row().items_center().gap(px(6.)).flex_shrink_0();
        if is_active {
            let b_stop = b.clone();
            let key_stop = key.clone();
            let w_stop = w.clone();
            let m_stop = m.clone();
            actions = actions.child(
                crate::ui::controls::peer_pressable(theme, "停止子 Agent", move || {
                    if !stopping.get_untracked()
                        && availability.get_untracked() == session_stop::Availability::Ready
                        && let Some((_, route, _, _)) = &key_stop
                        && stop_action.begin(None).is_some()
                    {
                        b_stop.send_worker_command(AppCommand::StopMatterSession(
                            w_stop.clone(),
                            m_stop.clone(),
                            route.clone(),
                        ))
                    }
                })
                .test_id("worker-composer-stop")
                .w(px(30.))
                .h(px(30.))
                .rounded(px(crate::ui::theme::RADIUS_PILL))
                .bg(if has_text {
                    p.control_fill
                } else {
                    p.keycap_bg
                })
                .items_center()
                .justify_center()
                .disabled(move || {
                    stopping.get() || availability.get() != session_stop::Availability::Ready
                })
                .hover(|s| s.opacity(0.88))
                .active(move |s| {
                    let s = s.opacity(0.80);
                    if crate::ui::motion::reduced() {
                        s
                    } else {
                        s.scale(0.95)
                    }
                })
                .label(move || {
                    if stopping.get() {
                        "正在停止…"
                    } else {
                        "停止子 Agent"
                    }
                    .to_owned()
                })
                .child(dynamic(move || {
                    let fg = if has_text {
                        p.graphite_base
                    } else {
                        p.keycap_fg
                    };
                    if stopping.get() {
                        crate::ui::controls::delayed_spinner(move || stopping.get(), 13., fg)
                    } else {
                        crate::ui::icons::peer_icon(Icon::Stop, 12., fg)
                    }
                })),
            );
        }
        if !stop_only {
            let send_btn = send.clone();
            actions = actions.child(
                crate::ui::controls::peer_pressable(theme, "发送", move || send_btn())
                    .test_id("worker-composer-send")
                    .disabled(move || effort_saving.get() && draft.with(|d| d.mode == Mode::Worker))
                    .w(px(30.))
                    .h(px(30.))
                    .rounded(px(crate::ui::theme::RADIUS_PILL))
                    .bg(p.keycap_bg)
                    .items_center()
                    .justify_center()
                    .hover(|s| s.opacity(0.88))
                    .active(move |s| {
                        let s = s.opacity(0.80);
                        if crate::ui::motion::reduced() {
                            s
                        } else {
                            s.scale(0.95)
                        }
                    })
                    .child(crate::ui::icons::peer_icon(
                        Icon::ArrowUp,
                        14.5,
                        p.keycap_fg,
                    )),
            );
        }
        actions
    });
    let controls = view()
        .w_full()
        .min_w_0()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(crate::ui::icons::peer_icon(
                    Icon::ShieldCheck,
                    13.,
                    p.graphite_mute,
                ))
                .child(
                    text(if read_only {
                        "只读隔离"
                    } else {
                        "按任务授权"
                    })
                    .text_size(px(11.))
                    .text_color(p.graphite_soft)
                    .truncate(),
                ),
        )
        .when_some(picker, |v, picker| v.child(picker))
        .child(actions);
    let visible = computed(move || draft.with(|d| d.expanded));
    let status = computed(move || draft.with(|d| d.status.clone()));
    let mode = computed(move || draft.with(|d| d.mode));
    let body = crate::ui::composer::dock_card(theme, signal(false))
        .when(session.is_some(), |v| v.test_id("worker-composer-card"));
    let field = editor_guard.track(input());
    #[cfg(feature = "local-acceptance")]
    let (body, field) = if session.is_some() {
        worker_editor.with_images(body, field, theme, draft, readable, zh)
    } else {
        (body, field)
    };
    let body = body
        .child(stop_notice)
        .child(
            field
                .w_full()
                .h(px(if session.is_some() { 28. } else { 42. }))
                .text_size(px(14.))
                .text_color(p.graphite_base)
                .test_id("worker-draft")
                .placeholder(if session.is_some() {
                    "向此子线程追问或补充要求…"
                } else {
                    "补充备注或说明…"
                })
                .value(move || {
                    if session.is_none() || readable.get() {
                        draft.with(|d| d.text.clone())
                    } else {
                        String::new()
                    }
                })
                .on_composition_change(move |c: &Composition| {
                    editor_guard.changed();
                    worker_editor.composition(c);
                    ime.update(|g| g.on_composition_change(c, now_ms()))
                })
                .on_change(move |s: &str| {
                    if session.is_some() && !readable.get_untracked() {
                        return;
                    }
                    let mut v = draft.get_untracked();
                    if !v.pending || matches!(v.mode, Mode::Bot | Mode::Worker) {
                        v.edit(s.into());
                        input_change(v);
                    }
                })
                .on_submit(move |_: &str| {
                    if ime.with_untracked(|g| g.should_submit_on_enter(false, false, now_ms())) {
                        enter();
                    }
                }),
        )
        .child(
            view()
                .w_full()
                .min_w_0()
                .flex_row()
                .when(session.is_some(), |row| row.flex_wrap())
                .gap(px(8.))
                .items_center()
                .child(dynamic(move || {
                    let mut row = view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .when(session.is_some(), |r| r.min_w_0().flex_wrap());
                    if session.is_some() {
                        let mut seg = view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(2.))
                            .p(px(2.))
                            .rounded(px(crate::ui::theme::RADIUS_CONTROL))
                            .bg(p.segment_track);
                        let settled = run_status.is_some_and(|s| s.get().settled_for_followup);
                        let recipient = match (settled, zh) {
                            (true, true) => "续派到此线程",
                            (true, false) => "Continue this thread",
                            (false, true) => "发给此子线程",
                            (false, false) => "Send to worker",
                        };
                        let has_decision = session
                            .is_some_and(|s| s.with(|s| s["coordinationDecision"].is_object()));
                        for (ty, name, tid) in [
                            (Mode::Worker, recipient, "worker-mode-worker"),
                            (Mode::Bot, "发给主持 Bot", "worker-mode-bot"),
                            (Mode::Note, "仅留备注", "worker-mode-note"),
                            (Mode::Decision, "答复协调", "worker-mode-decision"),
                        ] {
                            if ty == Mode::Decision && !has_decision {
                                continue;
                            }
                            let cb = mode_change.clone();
                            let active_seg = mode.get() == ty;
                            seg = seg.child(
                                crate::ui::controls::peer_pressable(theme, name, move || {
                                    let mut v = draft.get_untracked();
                                    if !v.pending && v.mode != ty {
                                        if !v.files.is_empty() {
                                            v.status = if zh {
                                                "请先移除图片再切换发送目标。"
                                            } else {
                                                "Remove the images before changing recipients."
                                            }
                                            .into();
                                            cb(v);
                                            return;
                                        }
                                        v.mode = ty;
                                        v.op.clear();
                                        v.status.clear();
                                        cb(v);
                                    }
                                })
                                .test_id(tid)
                                .h(px(24.))
                                .px(px(8.))
                                .rounded(px(crate::ui::theme::RADIUS_CHIP))
                                .items_center()
                                .justify_center()
                                .bg(if active_seg {
                                    p.segment_active_bg
                                } else {
                                    p.segment_track.opacity(0.0)
                                })
                                .child(
                                    text(name)
                                        .text_size(px(11.5))
                                        .font_weight(if active_seg {
                                            FontWeight::MEDIUM
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if active_seg {
                                            p.segment_active_fg
                                        } else {
                                            p.graphite_soft
                                        })
                                        .whitespace_nowrap(),
                                ),
                            );
                        }
                        row = row.child(seg);
                    } else {
                        for (ty, name) in [
                            (Mode::Bot, "发给机器人"),
                            (Mode::Note, "仅留备注"),
                            (Mode::Revision, "追改清单"),
                        ] {
                            let cb = mode_change.clone();
                            row = row.child(
                                crate::ui::controls::PeerButton::ghost(theme, name)
                                    .height(24.0)
                                    .padding_x(7.0)
                                    .radius(crate::ui::theme::RADIUS_CHIP)
                                    .selected_when(move || mode.get() == ty)
                                    .on_press(move || {
                                        let mut v = draft.get_untracked();
                                        if !v.pending && v.mode != ty {
                                            v.mode = ty;
                                            v.op.clear();
                                            v.status.clear();
                                            cb(v);
                                        }
                                    })
                                    .build(),
                            );
                        }
                    }
                    row.child(
                        text(status.get())
                            .text_size(px(11.))
                            .text_color(p.graphite_soft),
                    )
                }))
                // Reserve the effort and send/stop controls as a group. On a
                // narrow pane the group wraps below the recipients.
                .child(if session.is_some() {
                    view().w(px(328.)).flex_grow(1.).min_w_0().child(controls)
                } else {
                    view().flex_1().min_w_0().child(controls)
                }),
        );
    let queue_tray_view = task.zip(worker_queue_key).map(|((run, session, _), qkey)| {
        let sid = run.session_id.clone();
        let epoch = run.follow_up_epoch;
        let workspace = d.workspace_id.clone();
        let read_only = run.is_read_only;
        let restore = change.clone();
        crate::ui::composer::queue_strip::queue_strip_slot(
            theme,
            UiStrings::for_locale(if zh { Locale::ZhCn } else { Locale::En }),
            qkey,
            crate::ui::composer::queue_strip::QueueStripCallbacks {
                editor: editor_key,
                guard: editor_guard,
                accept: Rc::new(move |take| {
                    let mut current = draft.get_untracked();
                    if !readable.get_untracked()
                        || (read_only && take.files.is_none())
                        || current.instance != instance
                        || !current.originals.is_empty()
                        || current.mode != Mode::Worker
                        || !current.expanded
                        || !current.text.is_empty()
                        || !current.files.is_empty()
                        || current.pending
                        || !current.op.is_empty()
                        || !ime.with_untracked(|g| g.should_submit_on_enter(false, false, now_ms()))
                        || !session.with_untracked(|s| {
                            s["workspaceId"].as_str() == Some(workspace.as_str())
                                && s["sessionId"].as_str() == Some(sid.as_str())
                                && s["followUpEpoch"].as_u64() == Some(epoch)
                        })
                    {
                        return false;
                    }
                    #[cfg(feature = "local-acceptance")]
                    if let Some(files) = take.files
                        && !files.is_empty() && !current.append_images(files) { return false; }
                    current.edit(take.text.to_owned());
                    if take.apply { restore(current); }
                    true
                }),
            },
        )
    });
    crate::ui::composer::dock_frame()
        .style_with(move |s| {
            if session.is_none() || readable.get() {
                s
            } else {
                s.hidden()
            }
        })
        .child(
            crate::ui::composer::dock_column()
                .when_some(queue_tray_view, |col, tray| col.child(tray))
                .child(body)
                .style_with(move |s| if visible.get() { s } else { s.hidden() }),
        )
        .child(
            secondary_button(
                theme,
                "补充备注或说明… · 静默备注",
                Some(Icon::Pencil),
                move || {
                    let mut v = draft.get_untracked();
                    v.expanded = true;
                    change(v);
                },
            )
            .style_with(move |s| if visible.get() { s.hidden() } else { s }),
        )
}

/// Direct follow-up composer + `排队消息` tray mounted on `StandaloneWorker`
/// execution stages (locked to `发给此子线程` with honest engine capability hint).
#[allow(clippy::too_many_arguments)]
pub(super) fn standalone_worker_composer(
    theme: Signal<FrostTheme>,
    locale: Locale,
    workspace_id: String,
    session_id: String,
    follow_up_epoch: u64,
    runtime_id: &str,
    session: Signal<Value>,
) -> View {
    let p = theme.get().palette();
    let zh = locale.is_zh();
    let bridge = use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
    let engine = crate::state::matter_input::engine_kind_from_executor(runtime_id);
    let qkey = crate::state::worker_queue::QueueTargetKey::standalone_worker(
        workspace_id.clone(),
        session_id.clone(),
    );
    let drafts = use_context::<Drafts>()
        .unwrap_or_else(|| Drafts(signal(BTreeMap::new())))
        .0;
    let editor_key = json!(["standalone", workspace_id, session_id, follow_up_epoch]).to_string();
    let readable = crate::ui::drafts::visible(&workspace_id);
    let key = worker_key(&workspace_id, editor_key.clone());
    let read = key.clone();
    let editor_guard = EditorGuard::new();
    let worker_editor = WorkerEditor::mount(
        drafts,
        key,
        Draft {
            mode: Mode::Worker,
            expanded: true,
            ..Default::default()
        },
        zh,
    );
    let current = computed(move || drafts.with(|all| all.get(&read).cloned().unwrap_or_default()));
    let draft = computed(move || current.with(|d| d.text.clone()));
    let status = computed(move || current.with(|d| d.status.clone()));
    let ime = signal(ImeCompositionGuard::new());
    effect(move || {
        current.with(|_| ());
        editor_guard.changed();
    });
    let effort_saving = signal(false);
    let picker = super::worker_effort::picker(
        theme,
        UiStrings::for_locale(locale),
        crate::rpc::worker_conversation::RunKey {
            ws: workspace_id.clone(),
            session: session_id.clone(),
            epoch: follow_up_epoch,
            expected: None,
        },
        session,
        super::worker_effort::Availability {
            visible: computed(move || readable.get()),
            editable: computed(move || {
                !current.with(|d| d.pending) && !ime.with(|g| g.is_composing())
            }),
            saving: effort_saving,
        },
        bridge.clone(),
    );
    let target = Target {
        workspace: workspace_id,
        session: session_id,
        epoch: follow_up_epoch,
        task: None,
    };
    #[cfg(feature = "local-acceptance")]
    worker_editor.observe(&target, &bridge);
    let send_action = {
        let submit = worker_editor.clone();
        Rc::new(move || {
            if readable.get_untracked() && !effort_saving.get_untracked() {
                submit.submit(&target, &bridge, None, ime, zh);
            }
        })
    };
    let restore = worker_editor.clone();
    let composition = worker_editor.clone();

    let queue_tray = crate::ui::composer::queue_strip::queue_strip_slot(
        theme,
        UiStrings::for_locale(locale),
        qkey,
        crate::ui::composer::queue_strip::QueueStripCallbacks {
            editor: editor_key,
            guard: editor_guard,
            accept: Rc::new(move |take| {
                let row = current.get_untracked();
                if !readable.get_untracked()
                    || row.instance != restore.instance
                    || row.pending || row.mode != Mode::Worker || !row.expanded
                    || !row.text.is_empty()
                    || !row.files.is_empty()
                    || !row.op.is_empty()
                    || !row.originals.is_empty()
                    || !ime.with_untracked(|g| g.should_submit_on_enter(false, false, now_ms()))
                {
                    return false;
                }
                let mut updated = row;
                #[cfg(feature = "local-acceptance")]
                if let Some(files) = take.files
                    && !files.is_empty() && !updated.append_images(files) { return false; }
                updated.edit(take.text.to_owned());
                if take.apply { restore.update(|row| *row = updated); }
                true
            }),
        },
    );

    let enter_send = Rc::clone(&send_action);
    let btn_send = Rc::clone(&send_action);
    let hint_text = crate::state::matter_input::engine_delivery_hint(engine, zh);
    let mode_label = if zh {
        "发给此子线程"
    } else {
        "Send to worker"
    };
    let placeholder_text = if zh {
        "向此子线程追问或继续对话…"
    } else {
        "Follow up with this worker…"
    };

    let body = crate::ui::composer::dock_card(theme, signal(false))
        .test_id("standalone-worker-composer");
    let field = editor_guard.track(input());
    #[cfg(feature = "local-acceptance")]
    let (body, field) = worker_editor.with_images(body, field, theme, current, readable, zh);
    let body = body
        .child(
            field
                .w_full()
                .h(px(30.))
                .text_size(px(14.))
                .text_color(p.graphite_base)
                .test_id("standalone-worker-draft")
                .placeholder(placeholder_text)
                .value(move || {
                    if readable.get() {
                        draft.get()
                    } else {
                        String::new()
                    }
                })
                .on_composition_change(move |c: &Composition| {
                    editor_guard.changed();
                    composition.composition(c);
                    ime.update(|g| g.on_composition_change(c, now_ms()))
                })
                .on_change(move |s: &str| {
                    if readable.get_untracked() {
                        worker_editor.edit(s);
                    }
                })
                .on_submit(move |_: &str| {
                    if ime.with_untracked(|g| g.should_submit_on_enter(false, false, now_ms())) {
                        enter_send();
                    }
                }),
        )
        .child(
            view()
                .w_full()
                .min_w_0()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .min_w_0()
                        .flex_1()
                        .child(
                            view()
                                .px(px(9.))
                                .py(px(4.))
                                .rounded(px(crate::ui::theme::RADIUS_CHIP))
                                .bg(p.segment_active_bg)
                                .child(
                                    text(mode_label)
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(p.segment_active_fg)
                                        .whitespace_nowrap(),
                                ),
                        )
                        .child(
                            text(hint_text)
                                .text_size(px(11.))
                                .text_color(p.graphite_mute)
                                .truncate(),
                        )
                        .child(
                            text(move || status.get())
                                .text_size(px(11.))
                                .text_color(p.graphite_soft)
                                .truncate(),
                        ),
                )
                .child(picker)
                .child(
                    crate::ui::controls::peer_pressable(
                        theme,
                        if zh { "发送" } else { "Send" },
                        move || btn_send(),
                    )
                    .test_id("standalone-worker-send")
                    .disabled(move || effort_saving.get())
                    .w(px(30.))
                    .h(px(30.))
                    .rounded(px(crate::ui::theme::RADIUS_PILL))
                    .bg(p.keycap_bg)
                    .items_center()
                    .justify_center()
                    .hover(|s| s.opacity(0.88))
                    .active(move |s| {
                        let s = s.opacity(0.80);
                        if crate::ui::motion::reduced() {
                            s
                        } else {
                            s.scale(0.95)
                        }
                    })
                    .child(crate::ui::icons::peer_icon(
                        Icon::ArrowUp,
                        14.5,
                        p.keycap_fg,
                    )),
                ),
        );

    crate::ui::composer::dock_frame()
        .style_with(move |s| if readable.get() { s } else { s.hidden() })
        .child(
            crate::ui::composer::dock_column()
                .child(queue_tray)
                .child(body),
        )
}
pub(super) fn coordination(
    theme: Signal<FrostTheme>,
    d: &MatterDetailSnapshot,
    r: Option<&MatterRunItem>,
) -> View {
    let p = theme.get().palette();
    let args = if let Some(run) = r {
        json!({"workspaceId":d.workspace_id,"sessionId":run.session_id,"followUpEpoch":run.follow_up_epoch})
    } else {
        json!({"workspaceId":d.workspace_id,"matterId":d.matter_id})
    };
    let open = signal(false);
    let rows = signal(Vec::<String>::new());
    let bridge = use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
    effect(move || {
        if !open.get() {
            return;
        }
        if bridge.is_embedded_capture() {
            rows.set(vec![
                "主持 Bot · 已确认验收范围".into(),
                "子 Agent · 已提交核对结果".into(),
            ]);
            return;
        }
        let b = bridge.clone();
        let args = args.clone();
        let _job = spawn(async move {
            let items = b
                .coordination(args)
                .await
                .map(|v| {
                    v.iter()
                        .filter_map(|i| i["summary"].as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_else(|| vec!["读取失败，请重新展开".into()]);
            let _ = rows.try_set(items);
        });
    });
    view()
        .flex_col()
        .child(secondary_button(
            theme,
            "协调日志",
            Some(Icon::HistoryLog),
            move || open.update(|v| *v = !*v),
        ))
        .child(dynamic(move || {
            let mut col = view().flex_col().gap(px(6.));
            if !open.get() {
                return col;
            }
            for line in rows.get() {
                col = col.child(text(line).text_size(px(12.)).text_color(p.graphite_soft));
            }
            view().child(scroll().max_h(px(180.)).child(col))
        }))
}

#[test]
fn draft_and_route_are_separate_for_each_worker_epoch() {
    let d = MatterDetailSnapshot {
        workspace_id: "w".into(),
        matter_id: "m".into(),
        ..Default::default()
    };
    let mut r = MatterRunItem {
        session_id: "s".into(),
        run_id: "r".into(),
        ..Default::default()
    };
    let old = key(&d, Some(&r));
    let route = r.route_key("w");
    r.follow_up_epoch = 1;
    assert_ne!(old, key(&d, Some(&r)));
    assert_ne!(route, r.route_key("w"));
    assert_ne!(key(&d, None), old);
    let draft = Draft {
        mode: Mode::Decision,
        op: "op".into(),
        text: "yes".into(),
        ..Default::default()
    };
    let (method, v) = draft
        .build_request("w", "m", 0, &json!({"requestId":"decision","revision":2}))
        .unwrap();
    assert_eq!(method, "project.session.submit_coordination_decision");
    assert_eq!(v["expectedRevision"], 2);
    assert_eq!(v["actorRef"], "user:desktop");
}

fn next_mode(m: Mode) -> Mode {
    match m {
        Mode::Bot => Mode::Note,
        Mode::Note => Mode::Revision,
        _ => Mode::Bot,
    }
}
#[test]
fn detail_mode_round_trip() {
    let mut m = Mode::Bot;
    for expected in [Mode::Note, Mode::Revision, Mode::Bot] {
        m = next_mode(m);
        assert_eq!(m, expected);
    }
}

fn show_stop(active: bool, text: &str) -> bool {
    active && text.trim().is_empty()
}
#[test]
fn task_dock_has_one_action_and_preserves_typed_followup() {
    assert!(show_stop(true, " "));
    assert!(!show_stop(true, "追问"));
    assert!(!show_stop(false, ""));
    assert_eq!(
        include_str!("matter_composer.rs")
            .split("#[test]\nfn task_dock")
            .next()
            .unwrap()
            .matches("AppCommand::StopMatterSession(")
            .count(),
        1
    );
    assert!(!include_str!("task_workspace.rs").contains("AppCommand::StopMatterSession("));
}

#[test]
fn live_identity_keeps_worker_draft_and_failure_copy_private() {
    use nsh_core::geometry::Size;
    #[component]
    fn WorkerDraftRoot() -> impl IntoElement {
        provide();
        provide_context(RuntimeBridge::new_isolated());
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
        let d = MatterDetailSnapshot {
            workspace_id: "w".into(),
            matter_id: "m".into(),
            ..Default::default()
        };
        let r = MatterRunItem {
            session_id: "s".into(),
            worker_conversation_id: Some("c".into()),
            executor_kind: "peer".into(),
            is_read_only: true,
            ..Default::default()
        };
        let key = r.review_key("w");
        let session = signal(Value::Null);
        let label = signal(String::new());
        provide_context(super::worker_stream::WorkerLabel(label));
        let frozen = r.clone();
        effect(move || {
            label.set(super::worker_stream::identity(
                &frozen,
                &key,
                &session.get(),
                strings,
            ))
        });
        view().w_full().flex_col()
            .child(view().on_press(move || session.set(json!({"workspaceId":"w","sessionId":"s","conversationId":"c","followUpEpoch":0,"runtimeIdentity":{"model":"tested","effort":"high"}}))).child(text("载入身份")))
            .child(super::worker_transcript::failure_view(theme,strings,"git_path_not_found","diag-fake"))
            .child(composer(theme,&d,Some((&r,session,live_status::observe(&d,&r,session,None))),None))
    }
    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<WorkerDraftRoot>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = Size::new(px(540.), px(640.));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.type_text("id:worker-draft", "请保留这条补充").unwrap();
    app.press("载入身份").unwrap();
    app.wait_for("Peer Core · tested · 高").unwrap();
    assert_eq!(
        app.screen().input_text("id:worker-draft").unwrap(),
        Some("请保留这条补充")
    );
    app.press("查看详情").unwrap();
    app.wait_for("复制诊断信息").unwrap();
    for word in ["git_path_not_found", "diag-", "诊断编号", "脱敏诊断已就绪"] {
        assert!(!app.screen().texts().iter().any(|v| v.contains(word)));
    }
    app.press("复制诊断信息").unwrap();
    assert_eq!(
        app.screen().clipboard(),
        Some("causeCode=git_path_not_found")
    );
    app.wait_for("id:已复制").unwrap();
}
