//! Project independent ledgers into one chronological reading surface.
use super::*;
use crate::{
    rpc::{
        DecisionGateCardModel, MatterCollaborationEvent as Event, MatterDetailSnapshot as Detail,
        MatterRunItem,
    },
    state::{RuntimeBridge, approvals::Pending},
    ui::{
        cat_avatar::{AvatarCornerMarker, BotAvatarSpec, CatMood, bot_avatar_view},
        controls::{icon_button, secondary_button},
        i18n::Locale,
        icons::{PeerIconName as Icon, peer_icon},
        runtime_fields::RuntimeFields,
        theme::{FONT_STACK_MONO, card_shadow},
    },
};
use nsh_core::{
    element::{element_ref, scroll, timer},
    geometry::px,
};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};
pub(super) struct Host {
    pub name: String,
    avatar: BotAvatarSpec,
    approvals: Vec<Pending>,
}
impl Host {
    pub fn new(d: &Detail) -> Self {
        let mut host = Self {
            name: "主持 Bot".into(),
            avatar: BotAvatarSpec::generated_for_key(&d.workspace_id),
            approvals: vec![],
        };
        if let Some(fields) = use_context::<RuntimeFields>() {
            fields.live.with_untracked(|s| {
                if let Some(bot) = s.bots.iter().find(|b| b.workspace_id == d.workspace_id) {
                    host.name = bot.display_name().to_string();
                    host.avatar = bot.avatar_spec();
                }
                if let Some(c) = s.conversations.get(&d.workspace_id) {
                    host.approvals = c
                        .pending
                        .iter()
                        .filter(|a| {
                            d.runs.iter().any(|r| {
                                (!a.session.is_empty() && a.session == r.session_id)
                                    || r.approval_id.as_ref() == Some(&a.id)
                            })
                        })
                        .cloned()
                        .collect();
                }
            });
        }
        host
    }
}
fn substantive(e: &Event) -> bool {
    !e.evidence_refs.is_empty()
        || !e.closing_blockers.is_empty()
        || e.artifact_path.is_some()
        || e.blocking
        || matches!(
            e.kind.as_str(),
            "comment"
                | "matter_comment"
                | "matter_thread_message"
                | "worker_coordination"
                | "matter_reviewed"
                | "progress"
                | "external_progress"
                | "question"
                | "reply"
                | "decision_asked"
                | "needs_you"
                | "decision_requested"
                | "owner_reply"
                | "decision_answered"
                | "submission"
                | "revision_request"
                | "resolution"
                | "matter_force_closed"
        )
}
enum Kind<'a> {
    Event(&'a Event),
    Run(&'a MatterRunItem, bool),
    Decision(DecisionGateCardModel),
    Approval(&'a Pending),
    Report,
}
struct Row<'a> {
    stamp: String,
    seq: i64,
    id: String,
    kind: Kind<'a>,
}
fn rows<'a>(d: &'a Detail, host: &'a Host) -> Vec<Row<'a>> {
    let mut out = vec![];
    for ev in &d.activities {
        if ev.kind == "matter_created" || ev.kind == "created" {
            continue;
        }
        if matches!(ev.kind.as_str(), "run_started" | "run_settled")
            && d.runs.iter().any(|r| Some(&r.run_id) == ev.run_id.as_ref())
            && !substantive(ev)
        {
            continue;
        }
        if matches!(
            ev.kind.as_str(),
            "needs_you" | "decision_asked" | "decision_requested"
        ) && d
            .open_gate
            .as_ref()
            .is_some_and(|g| g.gate_id == ev.activity_id)
        {
            continue;
        }
        out.push(Row {
            stamp: ev.created_at.clone(),
            seq: ev.seq,
            id: format!("event:{}", ev.activity_id),
            kind: Kind::Event(ev),
        });
    }
    for r in &d.runs {
        let times = d.run_times.get(&r.run_id);
        for finished in [false, true] {
            if finished && r.is_active() {
                continue;
            }
            let event = d.activities.iter().find(|e| {
                e.run_id.as_ref() == Some(&r.run_id)
                    && e.kind
                        == if finished {
                            "run_settled"
                        } else {
                            "run_started"
                        }
            });
            let stamp = times
                .map(|t| if finished { &t.1 } else { &t.0 })
                .filter(|s| !s.is_empty())
                .cloned()
                .or_else(|| event.map(|e| e.created_at.clone()))
                .unwrap_or_default();
            if !finished && !r.is_active() && stamp.is_empty() {
                continue;
            }
            out.push(Row {
                stamp,
                seq: event.map_or(if finished { i64::MAX - 2 } else { 0 }, |e| e.seq),
                id: format!("run:{}:{finished}", r.route_key(&d.workspace_id)),
                kind: Kind::Run(r, finished),
            });
        }
    }
    if !d.report_markdown.is_empty() {
        out.push(Row {
            stamp: d
                .report_artifact
                .as_ref()
                .and_then(|r| r.updated_at.clone())
                .unwrap_or_default(),
            seq: i64::MAX - 1,
            id: "report".into(),
            kind: Kind::Report,
        });
    }
    if let Some(g) = &d.open_gate
        && !d.is_terminal()
    {
        let mut gates = vec![];
        if d.decision_source["gateId"] == g.gate_id {
            for q in d.decision_source["questions"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let mut src = d.decision_source.clone();
                src["questions"] = json!([q]);
                if let Some(card) = crate::rpc::matter::decode_gate(&src, &d.matter_id) {
                    gates.push(card);
                }
            }
        }
        if gates.is_empty() {
            gates.push(g.clone())
        }
        for (i, card) in gates.into_iter().enumerate() {
            out.push(Row {
                stamp: d.decision_source["createdAt"]
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                seq: i as i64,
                id: format!("decision:{}:{}", card.gate_id, card.question_id),
                kind: Kind::Decision(card),
            });
        }
    }
    for a in &host.approvals {
        out.push(Row {
            stamp: String::new(),
            seq: i64::MAX,
            id: format!("approval:{}", a.id),
            kind: Kind::Approval(a),
        });
    }
    out.sort_by_cached_key(|r| {
        (
            crate::local_time::instant(&r.stamp).map_or(i64::MAX, |t| t.timestamp_millis()),
            r.seq,
            r.id.clone(),
        )
    });
    out
}
fn next(index: usize, len: usize, forward: bool) -> usize {
    (index + if forward { 1 } else { len - 1 }) % len
}
type Anchor = Option<(String, f32)>;
pub(super) fn feed(
    theme: Signal<FrostTheme>,
    locale: Locale,
    d: &Detail,
    c: &MatterDetailCallbacks,
    host: &Host,
    anchor: Anchor,
    remember: impl Fn(Anchor) + 'static,
) -> (View, View) {
    let strings = UiStrings::for_locale(locale);
    let p = theme.get().palette();
    let handle = element_ref();
    let away = signal(anchor.is_some());
    let selected = signal(0usize);
    let highlight = signal(None::<usize>);
    let mut entries = Vec::new();
    let mut jumps = Vec::new();
    let offsets = Rc::new(RefCell::new(Vec::<(String, f32)>::new()));
    let restore = Rc::new(Cell::new(true));
    let mut body = view()
        .w_full()
        .flex_col()
        .gap(px(9.))
        .px(px(14.))
        .pt(px(10.))
        .pb(px(18.));
    if d.has_more_activities {
        let load = c.on_load_more_events.clone();
        body = body.child(secondary_button(
            theme,
            strings.load_older_messages,
            Some(Icon::History),
            move || load(),
        ));
    }
    for row in rows(d, host) {
        let time = crate::local_time::display(&row.stamp);
        let mut pending = false;
        let node = match row.kind {
            Kind::Run(r, false) => {
                let select = c.on_select_run.clone();
                let key = r.route_key(&d.workspace_id);
                process(
                    theme,
                    Icon::AgentOrbit,
                    format!("{} 启动了子 Agent · {}", host.name, r.role_label),
                    time,
                )
                .cursor_pointer()
                .on_press(move || select(key.clone()))
            }
            Kind::Run(r, true) => {
                let select = c.on_select_run.clone();
                let key = r.route_key(&d.workspace_id);
                let (icon, color, label) = if r.is_failed() {
                    (Icon::Warning, p.state_danger, "执行异常")
                } else if matches!(
                    r.state.as_str(),
                    "done" | "completed" | "succeeded" | "success" | "delivered"
                ) {
                    (Icon::Check, p.state_success, "已完成")
                } else {
                    (Icon::Clock, p.graphite_mute, "已结束")
                };
                let mut card = paper(theme)
                    .cursor_pointer()
                    .label(format!("查看执行现场 · {}", r.role_label))
                    .on_press(move || select(key.clone()))
                    .child(author(theme, host, None, time, None))
                    .child(
                        view()
                            .flex_row()
                            .gap(px(6.))
                            .child(peer_icon(icon, 15., color))
                            .child(
                                view().flex_1().child(
                                    text(format!("子 Agent {label} · {}", r.role_label))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(px(12.5))
                                        .text_color(p.graphite_base),
                                ),
                            ),
                    );
                if !r.summary.is_empty() {
                    card = card.child(
                        view().pl(px(21.)).child(
                            text(r.summary.clone())
                                .line_height(px(17.))
                                .text_color(p.graphite_soft)
                                .text_size(px(11.5)),
                        ),
                    );
                }
                if let Some(path) = r.report_path.clone() {
                    let open = c.on_open_evidence_file.clone();
                    card = card.child(associations::action(theme, "查看报告", move || {
                        open(path.clone())
                    }));
                }
                card
            }
            Kind::Event(e) if !substantive(e) => {
                let icon = match e.kind.as_str() {
                    "worktree_created" | "worktree_attached" => Icon::GitBranch,
                    "wait_armed" | "wait_created" | "matter_waiting" => Icon::Clock,
                    _ => Icon::History,
                };
                process(theme, icon, e.text(locale.is_zh()).into(), time)
            }
            Kind::Event(e) => {
                let identity = match e.actor_label.as_str() {
                    "你" | "user" | "owner" => Some(match e.kind.as_str() {
                        "matter_comment" | "comment" => "我 · 仅备注",
                        "revision_request" => "我 · 追改清单",
                        _ => "我",
                    }),
                    "执行助手" | "worker" => Some("子 Agent"),
                    "系统" => Some("系统"),
                    _ => None,
                };
                let content = e.text(locale.is_zh()).to_owned();
                let mut card = paper(theme).child(author(
                    theme,
                    host,
                    identity,
                    time,
                    Some((matter_composer::key(d, None), content.clone())),
                ));
                if matches!(e.kind.as_str(), "decision_answered" | "owner_reply") {
                    card = card.child(
                        text("已拍板")
                            .text_size(px(11.))
                            .text_color(p.state_success),
                    );
                }
                if e.blocking {
                    card = card.child(text("等待答复").text_size(px(11.)).text_color(p.state_warn));
                }
                card = card.child(collapsible(theme, strings, content));
                for blocker in &e.closing_blockers {
                    card = card.child(
                        text(blocker.display_label(locale))
                            .text_size(px(11.))
                            .text_color(p.graphite_soft),
                    );
                }
                for file in e.evidence_refs.iter().chain(e.artifact_path.iter()) {
                    let open = c.on_open_evidence_file.clone();
                    let file = file.clone();
                    card = card.child(associations::action(theme, file.clone(), move || {
                        open(file.clone())
                    }));
                }
                card
            }
            Kind::Decision(g) => {
                let saved = d.decision_answers.get(&g.question_id);
                pending = saved.is_none()
                    || d.decision_answers.len()
                        == d.decision_source["questions"]
                            .as_array()
                            .map_or(0, Vec::len);
                let mut card = paper(theme)
                    .border_l(px(3.))
                    .border_color(p.state_warn)
                    .child(author(theme, host, None, time, None))
                    .child(
                        text(if saved.is_some() {
                            "已选择 · 待整组提交"
                        } else {
                            "需要你拍板"
                        })
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.state_warn)
                        .text_size(px(11.5)),
                    );
                if let Some(v) = saved {
                    let label = g
                        .options
                        .iter()
                        .find(|o| v["optionId"] == o.id)
                        .map(|o| o.label.as_str())
                        .or(v["text"].as_str())
                        .unwrap_or_default();
                    card = card.child(
                        text(label.to_owned())
                            .text_size(px(12.))
                            .text_color(p.graphite_soft),
                    );
                }
                card.child(cards::decision_gate_focus_card(
                    theme, strings, &g, &c.focus,
                ))
            }
            Kind::Approval(a) => {
                pending = true;
                let b = use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
                view().border_l(px(3.)).border_color(p.state_warn).child(
                    crate::ui::conversation::approvals::approval_card(
                        theme,
                        strings,
                        &b,
                        &d.workspace_id,
                        a,
                    ),
                )
            }
            Kind::Report => paper(theme)
                .child(author(theme, host, None, time, None))
                .child(crate::ui::conversation::markdown::rich_markdown_view(
                    theme,
                    strings,
                    &d.report_markdown,
                    false,
                    use_context().unwrap_or_default(),
                    c.on_open_external_url.clone(),
                    c.on_expand_canvas.clone(),
                )),
        };
        let index = entries.len();
        let id = row.id;
        if pending {
            jumps.push(index);
        }
        let positions = offsets.clone();
        positions.borrow_mut().push((id.clone(), 0.));
        let initial = anchor.clone();
        let restore = restore.clone();
        entries.push(
            view()
                .flex_shrink_0()
                .rounded(px(12.))
                .style_with(move |s| {
                    if highlight.get() == Some(index) {
                        s.border_1().border_color(p.state_warn)
                    } else {
                        s
                    }
                })
                .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
                    let y = b.origin.y.0;
                    positions.borrow_mut()[index].1 = y;
                    if let Some((key, delta)) = &initial
                        && key == &id
                        && restore.replace(false)
                    {
                        handle.scroll_to_offset(px((y + delta).max(0.)), false);
                    }
                })
                .child(node),
        );
    }
    body = body.children(entries);
    let slot = select_matter_focus_slot(d, locale);
    if matches!(
        slot,
        MatterFocusSlot::Settled { .. }
            | MatterFocusSlot::FailureReceipt { .. }
            | MatterFocusSlot::DeliveryReview { .. }
    ) && !(matches!(
        slot,
        MatterFocusSlot::DeliveryReview {
            kind: DeliveryReviewKind::DirtyWorktree { .. },
            ..
        }
    ) && !d.active_runs().is_empty())
    {
        body = body.child(cards::matter_focus_slot_view(
            theme, locale, strings, &slot, &c.focus,
        ));
    }
    if d.finalization_retryable && !d.is_terminal() {
        let retry = c.focus.on_retry_finalization.clone();
        body = body.child(secondary_button(
            theme,
            "重试核验",
            Some(Icon::Refresh),
            move || retry(),
        ));
    }
    let positions = offsets.clone();
    let feed = scroll()
        .flex_1()
        .min_h_0()
        .element_ref(&handle)
        .on_scroll(move |e: &ScrollEvent| {
            let up = e.content_size.height.0 - e.size.height.0 - e.offset.y.0 > 40.;
            if away.get_untracked() != up {
                away.set(up);
            }
            let pos = positions
                .borrow()
                .iter()
                .rev()
                .find(|(_, y)| *y <= e.offset.y.0 + 10.)
                .map(|(id, y)| (id.clone(), e.offset.y.0 - y));
            remember(if up { pos } else { None });
        })
        .child(
            body.on_layout(move |_: &nsh_core::Bounds<nsh_core::Points>| {
                if anchor.is_none() && restore.replace(false) {
                    handle.scroll_to_end(false);
                }
            }),
        );
    let frame = view()
        .relative()
        .flex_1()
        .min_h_0()
        .child(feed)
        .child(dynamic(move || {
            away.get().then(|| {
                view()
                    .absolute()
                    .right(px(16.))
                    .bottom(px(5.))
                    .rounded(px(9.))
                    .bg(p.paper_raised)
                    .shadow(card_shadow(theme.get()))
                    .child(icon_button(
                        theme,
                        Icon::ArrowDown,
                        14.,
                        28.,
                        "回到最新",
                        || false,
                        move || handle.scroll_to_end(!crate::ui::motion::reduced()),
                    ))
            })
        }));
    let mut nav = view().flex_row().items_center();
    let count = jumps.len();
    if count > 0 {
        nav = nav.child(
            text(move || format!("{} / {count}", selected.get() + 1))
                .text_size(px(10.5))
                .text_color(p.graphite_soft),
        );
        for forward in [false, true] {
            let jumps = jumps.clone();
            let positions = offsets.clone();
            nav = nav.child(icon_button(
                theme,
                if forward {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronUp
                },
                11.,
                18.,
                if forward { "下一项" } else { "上一项" },
                || false,
                move || {
                    let i = next(selected.get_untracked(), count, forward);
                    selected.set(i);
                    let index = jumps[i];
                    handle.scroll_to_offset(
                        px((positions.borrow()[index].1 - 10.).max(0.)),
                        !crate::ui::motion::reduced(),
                    );
                    highlight.set(Some(index));
                    spawn(async move {
                        timer(Duration::from_millis(950)).await;
                        if highlight.try_get() == Some(Some(index)) {
                            highlight.set(None);
                        }
                    });
                },
            ));
        }
    }
    (frame, nav)
}
fn paper(theme: Signal<FrostTheme>) -> View {
    let t = theme.get();
    view()
        .p(px(12.))
        .rounded(px(12.))
        .bg(t.palette().paper_raised)
        .shadow(card_shadow(t))
        .flex_col()
        .gap(px(7.))
        .min_w_0()
}
fn clock(theme: Signal<FrostTheme>, stamp: String) -> View {
    view().flex_shrink_0().child(
        text(stamp)
            .font_family(FONT_STACK_MONO)
            .text_size(px(10.5))
            .text_color(theme.get().palette().graphite_mute),
    )
}
fn author(
    theme: Signal<FrostTheme>,
    host: &Host,
    identity: Option<&str>,
    stamp: String,
    quote: Option<(String, String)>,
) -> View {
    let p = theme.get().palette();
    let mut head = view().flex_row().items_center().gap(px(6.));
    if identity.is_none() {
        head = head.child(bot_avatar_view(
            host.avatar,
            None,
            22.,
            7.,
            theme.get().is_dark(),
            CatMood::Idle,
            None,
            None,
            AvatarCornerMarker::None,
            p.paper_raised,
            p,
        ));
    }
    head = head
        .child(
            view().flex_1().child(
                text(identity.unwrap_or(&host.name).to_owned())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.))
                    .text_color(p.graphite_base),
            ),
        )
        .child(clock(theme, stamp));
    if let Some((key, body)) = quote {
        head = head.child(icon_button(
            theme,
            Icon::Quote,
            13.,
            20.,
            "引用",
            || false,
            matter_composer::quote(key, body),
        ));
    }
    head
}
fn process(theme: Signal<FrostTheme>, icon: Icon, label: String, time: String) -> View {
    let p = theme.get().palette();
    view()
        .flex_row()
        .gap(px(7.))
        .px(px(3.))
        .py(px(2.))
        .child(peer_icon(icon, 16., p.graphite_mute))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .max_h(px(34.))
                .overflow_hidden()
                .child(
                    text(label)
                        .text_size(px(11.5))
                        .line_height(px(17.))
                        .text_color(p.graphite_soft),
                ),
        )
        .child(clock(theme, time))
}
fn collapsible(theme: Signal<FrostTheme>, strings: UiStrings, body: String) -> View {
    let open = signal(false);
    let long = signal(false);
    let p = theme.get().palette();
    view()
        .flex_col()
        .gap(px(4.))
        .child(
            view()
                .overflow_hidden()
                .style_with(move |s| if open.get() { s } else { s.max_h(px(86.)) })
                .child(super::prose(theme, strings, &body).on_layout(
                    move |b: &nsh_core::Bounds<nsh_core::Points>| {
                        let v = b.size.height.0 > 86.;
                        if long.get_untracked() != v {
                            long.set(v);
                        }
                    },
                )),
        )
        .child(dynamic(move || {
            long.get().then(|| {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(3.))
                    .cursor_pointer()
                    .label("展开或收起")
                    .on_press(move || open.update(|v| *v = !*v))
                    .child(
                        text(if open.get() { "收起" } else { "展开" })
                            .text_size(px(11.5))
                            .text_color(p.graphite_soft),
                    )
                    .child(peer_icon(
                        if open.get() {
                            Icon::ChevronUp
                        } else {
                            Icon::ChevronRight
                        },
                        11.,
                        p.graphite_soft,
                    ))
            })
        }))
}
#[test]
fn chronological_and_pending_navigation() {
    let mut d = Detail::default();
    for (seq, kind) in [(4, "reply"), (1, "run_started"), (3, "progress")] {
        d.activities.push(Event {
            activity_id: seq.to_string(),
            seq,
            kind: kind.into(),
            ..Default::default()
        });
    }
    let h = Host {
        name: String::new(),
        avatar: BotAvatarSpec::global_peer(),
        approvals: vec![],
    };
    assert_eq!(
        rows(&d, &h).iter().map(|r| r.seq).collect::<Vec<_>>(),
        [1, 3, 4]
    );
    assert!(!substantive(&d.activities[1]));
    assert!(substantive(&d.activities[2]));
    assert_eq!(next(0, 2, false), 1);
    assert_eq!(next(1, 2, true), 0);
}
