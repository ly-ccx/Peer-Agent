use super::*;
use crate::{
    rpc::{MatterDetailSnapshot, MatterRunItem},
    state::{
        AppCommand, RuntimeBridge,
        matter_input::{Draft, Mode},
    },
    ui::{
        composer::{ime::ImeCompositionGuard, now_ms},
        controls::{icon_button, secondary_button},
        icons::PeerIconName as Icon,
    },
};
use nsh_core::{
    element::{input, scroll},
    geometry::px,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, rc::Rc, sync::Arc};

#[derive(Clone, Copy)]
struct Drafts(Signal<BTreeMap<String, Draft>>);
pub(crate) fn provide() {
    provide_context(Drafts(signal(BTreeMap::new())));
}
pub(super) fn key(d: &MatterDetailSnapshot, run: Option<&MatterRunItem>) -> String {
    json!([
        d.workspace_id,
        d.matter_id,
        run.map(|r| (&r.session_id, r.follow_up_epoch))
    ])
    .to_string()
}
pub(super) fn quote(k: String, body: String) -> impl Fn() {
    let target = use_context::<Drafts>();
    move || {
        if let Some(drafts) = target {
            drafts.0.update(|all| {
                let d = all.entry(k.clone()).or_default();
                if !d.pending {
                    d.mode = Mode::Bot;
                    d.expanded = true;
                    d.edit(format!("> {}\n{}", body.replace('\n', "\n> "), d.text));
                }
            });
        }
    }
}
pub(super) fn composer(
    theme: Signal<FrostTheme>,
    d: &MatterDetailSnapshot,
    task: Option<(&MatterRunItem, Signal<Value>)>,
    detail_controls: Option<(String, View)>,
) -> View {
    let p = theme.get().palette();
    let drafts = use_context::<Drafts>()
        .unwrap_or_else(|| Drafts(signal(BTreeMap::new())))
        .0;
    let k = key(d, task.map(|v| v.0));
    let ws = d.workspace_id.clone();
    let mid = d.matter_id.clone();
    let revision = d.revision;
    let bridge = use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
    let session = task.map(|v| v.1);
    let initial = Draft {
        mode: Mode::Bot,
        expanded: true,
        ..Default::default()
    };
    let receipt_key = k.clone();
    let read = k.clone();
    let draft = computed(move || {
        drafts.with(|all| all.get(&read).cloned().unwrap_or_else(|| initial.clone()))
    });
    let change = Rc::new(move |mut next: Draft| {
        if next.text.trim().is_empty() {
            next.op.clear();
        }
        drafts.update(|map| {
            map.insert(k.clone(), next);
        });
    });
    let change_send = change.clone();
    let b = bridge.clone();
    let w = ws.clone();
    let m = mid.clone();
    let send = Rc::new(move || {
        let mut current = draft.get_untracked();
        if current.pending || current.text.trim().is_empty() {
            return;
        }
        let s = session.map(|s| s.get_untracked()).unwrap_or_default();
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
                && now.op == current.op
            {
                now.pending = false;
                if ok {
                    now.edit(String::new());
                    now.status = if now.mode == Mode::Bot {
                        "已加入队列"
                    } else {
                        "已提交"
                    }
                    .into();
                } else {
                    now.status = "提交未确认，草稿已保留".into();
                }
                update(now);
            }
        });
    });
    let ime = signal(ImeCompositionGuard::new());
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
        let row = view()
            .flex_row()
            .items_center()
            .w_full()
            .gap(px(4.))
            .p(px(6.))
            .rounded(px(12.))
            .bg(p.paper_raised)
            .shadow(crate::ui::theme::card_shadow(theme.get()))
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
                        let hint = match mode.get() {
                            Mode::Note => "记一条仅自己可见的静默备注…".to_owned(),
                            Mode::Revision => "列出需要追改的内容…".into(),
                            _ => format!("添加评论，或直接指示 {bot} 推进…"),
                        };
                        input()
                            .w_full()
                            .min_h(px(24.))
                            .style_with(move |s| {
                                if draft.with(|d| d.text.is_empty()) {
                                    s.h(px(24.))
                                } else {
                                    s.max_h(px(76.))
                                }
                            })
                            .multiline(true)
                            .submit_behavior(SubmitBehavior::Submit)
                            .text_size(px(12.))
                            .text_color(p.graphite_base)
                            .caret_color(p.graphite_base)
                            .placeholder_color(p.graphite_mute)
                            .placeholder(
                                if crate::ui::columns::current().right() < 410. || d_has_gate {
                                    "添加评论…".to_string()
                                } else {
                                    hint.clone()
                                },
                            )
                            .label(hint)
                            .value(move || draft.with(|d| d.text.clone()))
                            .on_composition_change(move |c: &Composition| {
                                ime.update(|g| g.on_composition_change(c, now_ms()))
                            })
                            .on_change(move |s: &str| {
                                let mut v = draft.get_untracked();
                                if !v.pending {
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
                view()
                    .px(px(6.))
                    .h(px(22.))
                    .rounded(px(8.))
                    .bg(p.control_hover)
                    .flex_row()
                    .items_center()
                    .gap(px(3.))
                    .cursor_pointer()
                    .label("评论模式")
                    .on_press(toggle)
                    .child(
                        text(move || match mode.get() {
                            Mode::Note => "仅留备注",
                            Mode::Revision => "追改清单",
                            _ => "发给 Bot",
                        })
                        .text_color(p.graphite_soft)
                        .text_size(px(11.)),
                    )
                    .child(crate::ui::icons::peer_icon(
                        Icon::ChevronDown,
                        10.,
                        p.graphite_soft,
                    )),
            )
            .child(nav)
            .child(
                view()
                    .w(px(25.))
                    .h(px(25.))
                    .rounded(px(13.))
                    .bg(p.graphite_base)
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .label("发送评论")
                    .on_press(move || send())
                    .child(crate::ui::icons::peer_icon(
                        Icon::ArrowUp,
                        15.,
                        p.paper_sheet,
                    )),
            );
        return view()
            .flex_shrink_0()
            .px(px(14.))
            .py(px(10.))
            .child(dynamic(move || {
                (!status.get().is_empty()).then(|| {
                    text(status.get())
                        .text_size(px(11.))
                        .text_color(p.graphite_soft)
                })
            }))
            .child(row);
    }
    let mut controls = view()
        .w_full()
        .min_w_0()
        .flex_row()
        .items_center()
        .gap(px(4.));
    if let Some((r, session)) = task {
        let id = r.session_id.clone();
        let active = r.is_active() && r.state != "stopping";
        let model = r.model.clone().unwrap_or_default();
        let access = if r.is_read_only {
            "只读"
        } else {
            "按任务授权"
        };
        let stop = Rc::new(move || {
            if active && !session.get_untracked().is_null() {
                bridge.send_worker_command(AppCommand::StopMatterSession(
                    ws.clone(),
                    mid.clone(),
                    id.clone(),
                ))
            }
        });
        controls = controls.child(
            view().flex_1().min_w_0().child(
                text(if model.trim().is_empty() {
                    access.into()
                } else {
                    format!("{access} · {model}")
                })
                .truncate()
                .text_color(p.graphite_soft)
                .text_size(px(11.)),
            ),
        );
        if active {
            let cb = stop.clone();
            controls = controls.child(icon_button(
                theme,
                Icon::Stop,
                13.,
                30.,
                "停止",
                || false,
                move || cb(),
            ));
        }
    } else {
        controls = controls.child(view().flex_1());
    }
    let controls = controls.child(icon_button(
        theme,
        Icon::Send,
        15.,
        30.,
        "发送",
        || false,
        move || send(),
    ));
    let visible = computed(move || draft.with(|d| d.expanded));
    let status = computed(move || draft.with(|d| d.status.clone()));
    let mode = computed(move || draft.with(|d| d.mode));
    let body = view()
        .w_full()
        .px(px(12.))
        .py(px(8.))
        .rounded(px(18.))
        .bg(p.paper_raised)
        .border_1()
        .border_color(p.hairline)
        .flex_col()
        .gap(px(4.))
        .child(dynamic(move || {
            let mut row = view().flex_row().items_center().gap(px(8.));
            for (ty, name) in [
                (
                    Mode::Bot,
                    if session.is_some() {
                        "发给主持 Bot · 本任务书"
                    } else {
                        "发给机器人"
                    },
                ),
                (Mode::Note, "静默备注"),
                (Mode::Revision, "追改清单"),
                (Mode::Decision, "答复协调"),
            ] {
                if (ty == Mode::Decision
                    && !session.is_some_and(|s| s.with(|s| s["coordinationDecision"].is_object())))
                    || (session.is_some() && matches!(ty, Mode::Note | Mode::Revision))
                {
                    continue;
                }
                let cb = mode_change.clone();
                row = row.child(
                    view()
                        .cursor_pointer()
                        .label(name)
                        .on_press(move || {
                            let mut v = draft.get_untracked();
                            if !v.pending && v.mode != ty {
                                v.mode = ty;
                                v.op.clear();
                                v.status.clear();
                                cb(v);
                            }
                        })
                        .child(
                            text(name)
                                .text_size(px(12.))
                                .text_color(if mode.get() == ty {
                                    p.graphite_base
                                } else {
                                    p.graphite_mute
                                })
                                .font_weight(FontWeight::MEDIUM),
                        ),
                );
            }
            row.child(
                text(status.get())
                    .text_size(px(11.))
                    .text_color(p.graphite_soft),
            )
        }))
        .child(
            input()
                .w_full()
                .h(px(if session.is_some() { 28. } else { 42. }))
                .text_size(px(14.))
                .text_color(p.graphite_base)
                .placeholder("补充备注或说明…")
                .value(move || draft.with(|d| d.text.clone()))
                .on_composition_change(move |c: &Composition| {
                    ime.update(|g| g.on_composition_change(c, now_ms()))
                })
                .on_change(move |s: &str| {
                    let mut v = draft.get_untracked();
                    if !v.pending {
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
        .child(controls);
    view()
        .w_full()
        .flex_shrink_0()
        .px(px(14.))
        .pb(px(12.))
        .child(body.style_with(move |s| if visible.get() { s } else { s.hidden() }))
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
        .request("w", "m", 0, &json!({"requestId":"decision","revision":2}))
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
