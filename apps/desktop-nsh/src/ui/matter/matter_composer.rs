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
    let k = key(d, run);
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
                        if !draft.text.contains(request) {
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
    let run = task.map(|(run, session)| {
        (
            run.session_id.clone(),
            run.is_active() && run.state != "stopping" && !d.is_terminal(),
            run.is_read_only,
            session,
        )
    });
    let identity = task.and_then(|_| use_context::<super::worker_stream::WorkerLabel>());
    let controls = dynamic(move || {
        let stop = draft.with(|v| {
            show_stop(
                run.as_ref().is_some_and(|(_, active, _, _)| *active),
                &v.text,
            )
        });
        let send = send.clone();
        let b = bridge.clone();
        let key = run.clone();
        let w = ws.clone();
        let m = mid.clone();
        view()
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
                        text(if run.as_ref().is_some_and(|r| r.2) {
                            "只读隔离"
                        } else {
                            "按任务授权"
                        })
                        .text_size(px(11.))
                        .text_color(p.graphite_soft),
                    )
                    .when_some(identity, |row, label| {
                        row.child(
                            view()
                                .flex_1()
                                .min_w_0()
                                .pl(px(5.))
                                .child(super::worker_transcript::identity_view(theme, label.0)),
                        )
                    }),
            )
            .child({
                let stopping = signal(false);
                let stop_btn = stop;
                effect(move || {
                    if !stop_btn && stopping.get_untracked() {
                        stopping.set(false);
                    }
                });
                view()
                    .w(px(32.))
                    .h(px(32.))
                    .rounded(px(16.))
                    .bg(p.graphite_base)
                    .items_center()
                    .justify_center()
                    .role(AccessibilityRole::Button)
                    .cursor_pointer()
                    .origin_center()
                    .transition_all()
                    .duration(move || {
                        if crate::ui::motion::reduced() {
                            0.
                        } else {
                            crate::ui::motion::DURATION_MORPH_MS
                        }
                    })
                    .ease_out()
                    .disabled(move || stop_btn && stopping.get())
                    .disabled_style(|s| s.opacity(0.55).cursor(nsh_core::Cursor::Default))
                    .hover(|s| s.opacity(0.88))
                    .active(move |s| {
                        let s = s.opacity(0.80);
                        if crate::ui::motion::reduced() {
                            s
                        } else {
                            s.scale(0.95)
                        }
                    })
                    .focus_visible(move |s| {
                        s.outline(px(2.))
                            .outline_offset(px(2.))
                            .outline_color(p.focus_ring)
                    })
                    .label(move || {
                        if stop_btn {
                            if stopping.get() {
                                "正在停止…"
                            } else {
                                "停止子 Agent"
                            }
                        } else {
                            "发送"
                        }
                        .to_owned()
                    })
                    .on_press(move || {
                        if stop_btn {
                            if !stopping.get_untracked()
                                && let Some((id, true, _, session)) = &key
                                && !session.get_untracked().is_null()
                            {
                                stopping.set(true);
                                b.send_worker_command(AppCommand::StopMatterSession(
                                    w.clone(),
                                    m.clone(),
                                    id.clone(),
                                ))
                            }
                        } else {
                            send()
                        }
                    })
                    .child(dynamic(move || {
                        if stop_btn && stopping.get() {
                            crate::ui::controls::delayed_spinner(
                                move || stopping.get(),
                                13.,
                                p.paper_sheet,
                            )
                        } else {
                            crate::ui::icons::peer_icon(
                                if stop_btn { Icon::Stop } else { Icon::ArrowUp },
                                16.,
                                p.paper_sheet,
                            )
                        }
                    }))
            })
    });
    let visible = computed(move || draft.with(|d| d.expanded));
    let status = computed(move || draft.with(|d| d.status.clone()));
    let mode = computed(move || draft.with(|d| d.mode));
    let body = crate::ui::composer::dock_card(theme, signal(false))
        .child(
            input()
                .w_full()
                .h(px(if session.is_some() { 28. } else { 42. }))
                .text_size(px(14.))
                .text_color(p.graphite_base)
                .test_id("worker-draft")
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
        .child(
            view()
                .w_full()
                .min_w_0()
                .flex_row()
                .gap(px(8.))
                .items_center()
                .child(dynamic(move || {
                    let mut row = view().flex_row().items_center().gap(px(8.));
                    if session.is_some() && mode.get() != Mode::Decision {
                        let cb = mode_change.clone();
                        let name = if mode.get() == Mode::Note {
                            "仅留备注"
                        } else {
                            "发给主持 Bot"
                        };
                        row = row.child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(5.))
                                .rounded(px(14.))
                                .px(px(10.))
                                .py(px(5.))
                                .bg(p.control_hover)
                                .cursor_pointer()
                                .label(name)
                                .on_press(move || {
                                    let mut v = draft.get_untracked();
                                    if !v.pending {
                                        v.mode = if v.mode == Mode::Note {
                                            Mode::Bot
                                        } else {
                                            Mode::Note
                                        };
                                        v.op.clear();
                                        v.status.clear();
                                        cb(v);
                                    }
                                })
                                .child(text(name).text_size(px(12.)).text_color(p.graphite_base))
                                .child(crate::ui::icons::peer_icon(
                                    Icon::ChevronDown,
                                    12.,
                                    p.graphite_soft,
                                )),
                        );
                    }
                    for (ty, name) in [
                        (
                            Mode::Bot,
                            if session.is_some() {
                                "发给主持 Bot"
                            } else {
                                "发给机器人"
                            },
                        ),
                        (Mode::Note, "仅留备注"),
                        (Mode::Revision, "追改清单"),
                        (Mode::Decision, "答复协调"),
                    ] {
                        if (ty == Mode::Decision
                            && !session
                                .is_some_and(|s| s.with(|s| s["coordinationDecision"].is_object())))
                            || (session.is_some()
                                && (ty == Mode::Revision
                                    || (mode.get() != Mode::Decision && ty != Mode::Decision)))
                        {
                            continue;
                        }
                        let cb = mode_change.clone();
                        row = row.child(
                            view()
                                .px(px(7.))
                                .py(px(4.))
                                .rounded(px(9.))
                                .bg(if mode.get() == ty {
                                    p.control_hover
                                } else {
                                    p.control_hover.opacity(0.)
                                })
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
                .child(view().flex_1().min_w_0().child(controls)),
        );
    crate::ui::composer::dock_frame()
        .child(
            crate::ui::composer::dock_column()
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
            .child(composer(theme,&d,Some((&r,session)),None))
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
