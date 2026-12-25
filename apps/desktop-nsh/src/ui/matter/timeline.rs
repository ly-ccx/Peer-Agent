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
        controls::{icon_button, secondary_button, status_dot},
        i18n::Locale,
        icons::{PeerIconName as Icon, peer_icon},
        runtime_fields::RuntimeFields,
        theme::{FONT_STACK_MONO, StatusTone},
    },
};
use nsh_core::{
    element::{element_ref, scroll, timer},
    geometry::px,
};
#[cfg(test)]
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};
pub(super) struct Host {
    pub name: String,
    pub(super) avatar: BotAvatarSpec,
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
            use crate::rpc::types::BotPresentation;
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
fn covered(e: &Event, d: &Detail) -> bool {
    if !matches!(e.actor.as_str(), "host" | "system")
        || e.blocking
        || !e.evidence_refs.is_empty()
        || !e.closing_blockers.is_empty()
        || !e.must_fix.is_empty()
        || e.reply_to.is_some()
    {
        return false;
    }
    // Settlements may carry only a result receipt. Never infer a match by
    // proximity, text, or session alone across follow-up epochs.
    let Some(r) = d.runs.iter().find(|r| match &e.run_id {
        Some(id) => !id.is_empty() && *id == r.run_id,
        None => {
            e.kind == "run_settled"
                && r.result_id
                    .as_deref()
                    .is_some_and(|id| !id.is_empty() && e.facts.result_ref.as_deref() == Some(id))
        }
    }) else {
        return false;
    };
    let facts_json = serde_json::to_value(&e.facts).unwrap_or(serde_json::Value::Null);
    let known = |keys: &[&str]| {
        facts_json.as_object().is_none_or(|o| {
            o.iter()
                .all(|(k, v)| v.is_null() || keys.contains(&k.as_str()))
        })
    };
    match e.kind.as_str() {
        "run_started" => {
            matches!(
                e.raw_body.as_deref(),
                None | Some("Run started." | "Run recorded." | "开始执行" | "开始执行。")
            ) && e
                .artifact_path
                .as_ref()
                .is_none_or(|p| p.rsplit(['/', '\\']).next() == Some("spec.md"))
                && e.facts
                    .session_id
                    .as_deref()
                    .is_none_or(|s| s == r.session_id)
                && known(&[
                    "runId",
                    "sessionId",
                    "executionContract",
                    "contractDigest",
                    "parentContractDigest",
                    "previousRunId",
                ])
        }
        "run_settled" => {
            matches!(
                e.raw_body.as_deref(),
                None | Some("执行结束" | "执行结束。" | "Run finished.")
            ) && e.artifact_path.is_none()
                && !r.is_active()
                && !r.is_failed()
                && (matches!(
                    r.state.as_str(),
                    "done" | "completed" | "success" | "succeeded" | "delivered"
                ) || matches!(
                    r.host_status.as_deref(),
                    Some("result_ready" | "accepted" | "completed")
                ))
                && known(&["runId", "ref"])
        }
        "status_changed" => {
            let phases = [
                "previousState",
                "previousHostStatus",
                "from",
                "to",
                "hostStatus",
                "state",
                "status",
                "toStatus",
            ];
            let progress = matches!(e.body.as_str(), "进行中" | "进行中。")
                && phases.iter().all(|k| {
                    facts_json[*k].is_null()
                        || matches!(
                            facts_json[*k].as_str(),
                            Some("queued" | "running" | "verifying" | "in_progress")
                        )
                });
            e.artifact_path.is_none()
                && (progress
                    || (e.raw_body.is_none()
                        && e.facts.from == e.facts.to
                        && e.facts.to.as_deref() == Some(r.state.as_str())
                        && matches!(r.state.as_str(), "running" | "completed")))
                && known(&[
                    "runId",
                    "previousState",
                    "previousHostStatus",
                    "from",
                    "to",
                    "hostStatus",
                    "state",
                    "status",
                    "toStatus",
                ])
        }
        _ => false,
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
    Decision(Box<DecisionGateCardModel>),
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
    let resolved = d
        .activities
        .iter()
        .filter(|e| e.kind == "decision_answered")
        .filter_map(|e| e.reply_to.as_deref())
        .collect::<std::collections::HashSet<_>>();
    for ev in &d.activities {
        if covered(ev, d) {
            continue;
        }
        if ev.kind == "decision_answered"
            && d.last_answered_gate
                .as_ref()
                .is_some_and(|g| ev.reply_to.as_ref() == Some(&g.gate_id))
            && ev.artifact_path.is_none()
            && ev.evidence_refs.is_empty()
            && !ev.blocking
            && ev.closing_blockers.is_empty()
        {
            continue;
        }
        if matches!(
            ev.kind.as_str(),
            "needs_you" | "decision_asked" | "decision_requested"
        ) && (resolved.contains(ev.activity_id.as_str())
            || d.open_gate
                .as_ref()
                .is_some_and(|g| g.gate_id == ev.activity_id))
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
            if !finished && !r.is_active() && stamp.is_empty() && event.is_none() {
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
    for (i, card) in crate::state::decisions::index::cards(d)
        .into_iter()
        .enumerate()
    {
        out.push(Row {
            stamp: card.created_at.clone(),
            seq: i as i64,
            id: card.row_id(),
            kind: Kind::Decision(Box::new(card)),
        });
    }
    for a in &host.approvals {
        out.push(Row {
            stamp: a.created_at.clone(),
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
fn jump_visible(content: f32, viewport: f32, offset: f32) -> bool {
    viewport > 0. && content > viewport && (content - viewport - offset).max(0.) > 80.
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
    let away = signal(false);
    let content = signal(0f32);
    let viewport = signal(0f32);
    let offset = signal(0f32);
    let capture = super::fixture::suite("r35-right-timeline-scrolled-jump-btn");
    effect(move || {
        let (h, v, y) = (content.get(), viewport.get(), offset.get());
        let show = jump_visible(h, v, y);
        if away.get_untracked() != show {
            away.set(show)
        }
    });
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
                let hover_bg = p.paper_hover;
                let active_bg = p.paper_active;
                let ring = p.focus_ring;
                let start_label = format!("{} 启动了子 Agent · {}", host.name, r.role_label);
                let _ = (hover_bg, active_bg, ring);
                let start =
                    crate::ui::controls::peer_pressable(theme, start_label.clone(), move || {
                        select(key.clone())
                    })
                    .w_full()
                    .rounded(px(crate::ui::theme::RADIUS_CHIP))
                    .px(px(4.))
                    .child(process(
                        theme,
                        Icon::AgentOrbit,
                        start_label,
                        time,
                    ));
                let line = view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(start.flex_1().min_w_0());
                let mut attachments = view().flex_col().gap(px(4.)).flex_shrink_0();
                let mut linked = std::collections::HashSet::new();
                for file in d
                    .activities
                    .iter()
                    .filter(|e| {
                        e.kind == "run_started"
                            && e.run_id.as_ref() == Some(&r.run_id)
                            && covered(e, d)
                            && e.artifact_path.is_some()
                    })
                    .filter_map(|e| e.artifact_path.clone())
                    .filter(|file| linked.insert(file.clone()))
                {
                    let open = c.on_open_evidence_file.clone();
                    let (_, hint) = associations::file_label(d, &file);
                    // The adjacent run already identifies the round.
                    attachments = attachments.child(
                        associations::action(theme, "任务约定 spec.md", move || {
                            open(file.clone())
                        })
                        .tooltip(associations::tooltip(theme, hint.clone()))
                        .label(hint),
                    );
                }
                line.when(!linked.is_empty(), |row| row.child(attachments))
            }
            Kind::Run(r, true) => {
                let (icon, color, label) = if r.is_failed() {
                    (Icon::Warning, p.state_danger, "执行异常")
                } else if matches!(
                    r.state.as_str(),
                    "done" | "completed" | "succeeded" | "success" | "delivered"
                ) || matches!(
                    r.host_status.as_deref(),
                    Some("result_ready" | "completed" | "delivered")
                ) {
                    (Icon::Check, p.state_success, "已完成")
                } else {
                    (Icon::Clock, p.graphite_mute, "已结束")
                };
                let mut card = paper(theme)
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
                if r.is_failed() || !r.summary.is_empty() {
                    let summary = if r.is_failed() {
                        crate::state::failure::present(
                            r.failure_code.as_deref().unwrap_or_default(),
                            "",
                            true,
                            strings.locale.is_zh(),
                        )
                        .title
                        .to_owned()
                    } else {
                        r.summary.clone()
                    };
                    card = card.child(
                        view().pl(px(21.)).child(
                            text(summary)
                                .line_height(px(17.))
                                .text_color(p.graphite_soft)
                                .text_size(px(11.5)),
                        ),
                    );
                }
                let mut actions = view().w_full().flex_row().items_center().gap(px(6.));
                if let Some(path) = r.report_path.clone() {
                    let open = c.on_open_evidence_file.clone();
                    actions =
                        actions.child(associations::action(theme, "查看报告", move || {
                            open(path.clone())
                        }));
                }
                let select = c.on_select_run.clone();
                let key = r.route_key(&d.workspace_id);
                if c.selected_run.as_ref() == Some(&r.run_id)
                    && let Some(show) = c.on_selected_trace.clone()
                {
                    actions =
                        actions.child(associations::action(theme, "过程记录", move || show()));
                } else {
                    let run_btn_label = if !r.role_label.trim().is_empty()
                        && !peer_state_kernel::is_generic_worker_label(&r.role_label)
                    {
                        r.role_label.clone()
                    } else {
                        "查看该轮记录".into()
                    };
                    actions =
                        actions.child(associations::action(theme, run_btn_label, move || {
                            select(key.clone())
                        }));
                }
                if let Some((route, session)) = &d.review_target
                    && route == &r.route_key(&d.workspace_id)
                    && let Ok(session_view) =
                        serde_json::from_value::<peer_contract::responses::WorkerSessionView>(
                            serde_json::to_value(session).unwrap_or_default(),
                        )
                    && let Some(params) = r
                        .review_key(&d.workspace_id)
                        .review_params(&session_view, &crate::ui::shell::next_op_id("verify"))
                        .and_then(|p| serde_json::to_value(p).ok())
                {
                    let b =
                        use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
                    let ws = d.workspace_id.clone();
                    let mid = d.matter_id.clone();
                    let locked = Cell::new(false);
                    let verify = move || {
                        if locked.replace(true) {
                            return;
                        }
                        b.send_worker_command(crate::state::AppCommand::ReverifyMatterSession {
                            workspace_id: ws.clone(),
                            matter_id: mid.clone(),
                            params: params.clone(),
                        });
                    };
                    if crate::ui::columns::current().right() < 300.
                        && let Some(air) =
                            use_context::<crate::ui::airspace::OverlayAirspaceCoordinator>()
                    {
                        actions = actions.child(
                            associations::menu_button(
                                air,
                                "更多",
                                vec![crate::ui::native_menu::Item::new("重新核验", verify)],
                            )
                            .h(px(26.))
                            .px(px(7.))
                            .rounded(px(crate::ui::theme::RADIUS_CHIP))
                            .bg(p.control_fill)
                            .child(peer_icon(
                                Icon::Ellipsis,
                                14.,
                                p.graphite_base,
                            )),
                        );
                    } else {
                        actions = actions.child(associations::action(theme, "重新核验", verify));
                    }
                }
                card = card.child(actions);
                card
            }
            Kind::Event(e) if matches!(e.kind.as_str(), "matter_created" | "created") => {
                let label = format!("{} 创建了此任务", host.name);
                paper(theme).child(author(theme, host, Some(&label), time, None))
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
                    (e.actor_label != "系统" && e.raw_body.is_some())
                        .then(|| (matter_composer::key(d, None), content.clone())),
                ));
                if e.kind == "decision_answered" {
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
                    let (label, hint) = associations::file_label(d, &file);
                    card = card.child(
                        associations::action(theme, label, move || open(file.clone()))
                            .tooltip(associations::tooltip(theme, hint.clone()))
                            .label(hint),
                    );
                }
                card
            }
            Kind::Decision(g) => {
                use crate::rpc::DecisionGateStatus as Status;
                pending = matches!(
                    g.status,
                    Status::Open | Status::Staged | Status::Pending | Status::UnknownPending
                );
                let card = paper(theme);
                if pending {
                    let b =
                        use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
                    let ws = d.workspace_id.clone();
                    let mid = d.matter_id.clone();
                    let mut focus_cbs = c.focus.clone();
                    if g.status == Status::UnknownPending {
                        focus_cbs.on_reopen = Rc::new(move || {
                            b.send_worker_command(crate::state::AppCommand::LoadMatterDetail {
                                workspace_id: ws.clone(),
                                matter_id: mid.clone(),
                            });
                        });
                    }
                    card.child(author(theme, host, None, time, None))
                        .child(decision_badge(theme, g.status == Status::Staged))
                        .child(cards::decision_gate_focus_card(
                            theme, strings, &g, &focus_cbs,
                        ))
                } else {
                    let summary = g
                        .answered_summary
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let label = match (g.status, summary) {
                        (Status::Answered, Some(s)) => format!("已拍板 · {s}"),
                        (Status::Answered, None) => "已拍板".to_owned(),
                        (_, Some(s)) => format!("正在同步决定 · {s}"),
                        (_, None) => "正在同步决定…".to_owned(),
                    };
                    card.child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(7.0))
                            .child(status_dot(StatusTone::Success, 6.5, None, p))
                            .child(text(label).text_size(px(12.)).text_color(p.graphite_base)),
                    )
                }
            }
            Kind::Approval(a) => {
                pending = true;
                let b = use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
                paper(theme).child(decision_badge(theme, false)).child(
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
                .rounded(px(crate::ui::theme::RADIUS_INSET))
                .style_with(move |s| {
                    if highlight.get() == Some(index) {
                        s.bg(p.state_warn_soft)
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
                        crate::ui::frost_scrollbar::mark_programmatic(handle);
                        handle.scroll_to_offset(px((y + delta).max(0.)), false);
                    }
                })
                .w_full()
                .min_w_0()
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
        .scrollbar(false)
        .flex_1()
        .min_h_0()
        .element_ref(&handle)
        .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| viewport.set(b.size.height.0))
        .on_scroll(move |e: &ScrollEvent| {
            let up = e.content_size.height.0 - e.size.height.0 - e.offset.y.0 > 40.;
            batch(|| {
                content.set(e.content_size.height.0);
                viewport.set(e.size.height.0);
                offset.set(e.offset.y.0);
            });
            let pos = positions
                .borrow()
                .iter()
                .rev()
                .find(|(_, y)| *y <= e.offset.y.0 + 10.)
                .map(|(id, y)| (id.clone(), e.offset.y.0 - y));
            remember(if up { pos } else { None });
        })
        .child(
            body.on_layout(move |bounds: &nsh_core::Bounds<nsh_core::Points>| {
                content.set(bounds.size.height.0);
                if !capture && anchor.is_none() && restore.replace(false) {
                    crate::ui::frost_scrollbar::mark_programmatic(handle);
                    handle.scroll_to_end(false);
                }
            }),
        );
    let feed_wrap = view()
        .relative()
        .flex_1()
        .min_h_0()
        .flex_col()
        .child(feed)
        .child(crate::ui::frost_scrollbar::vertical(
            theme,
            handle,
            || 4.0,
            || 4.0,
            "matter-timeline-scrollbar",
        ));
    let jump_motion = crate::ui::motion::Presence::inline(move || away.get());
    let frame = view().flex_col().flex_1().min_h_0().child(feed_wrap).child(
        view()
            .w_full()
            .flex_shrink_0()
            .flex_row()
            .justify_center()
            .items_center()
            .h(px(36.))
            .child(when(
                move || jump_motion.mounted.get(),
                move || {
                    jump_motion
                        .bind(
                            crate::ui::surface_effects::interactive_glass_pill(
                                view().relative().rounded(px(crate::ui::theme::RADIUS_PILL)),
                                theme.get(),
                            )
                            .test_id("matter-jump-bottom")
                            .child(icon_button(
                                theme,
                                Icon::ArrowDown,
                                14.,
                                28.,
                                "回到最新",
                                || false,
                                move || handle.scroll_to_end(!crate::ui::motion::reduced()),
                            )),
                        )
                        .into_element()
                },
            )),
    );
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
                    crate::ui::frost_scrollbar::mark_programmatic(handle);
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
fn decision_badge(theme: Signal<FrostTheme>, selected: bool) -> View {
    let p = theme.get().palette();
    view()
        .self_start()
        .px(px(9.))
        .py(px(4.))
        .rounded(px(crate::ui::theme::RADIUS_PILL))
        .border_curve(crate::ui::theme::CURVE_PILL)
        .bg(p.state_warn_soft)
        .child(
            text(if selected {
                "已选择 · 待整组提交"
            } else {
                "需要你拍板"
            })
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.state_warn)
            .text_size(px(11.5)),
        )
}
fn paper(theme: Signal<FrostTheme>) -> View {
    crate::ui::surface_effects::sheet(theme)
        .p(px(12.))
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
        .py(px(2.))
        .label(label.clone())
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
    let _p = theme.get().palette();
    view()
        .flex_col()
        .gap(px(4.))
        .child(
            view()
                .overflow_hidden()
                .style_with(move |s| if open.get() { s } else { s.max_h(px(102.)) })
                .child(super::prose(theme, strings, &body).on_layout(
                    move |b: &nsh_core::Bounds<nsh_core::Points>| {
                        let v = b.size.height.0 > 102.;
                        if long.get_untracked() != v {
                            long.set(v);
                        }
                    },
                )),
        )
        .child(dynamic(move || {
            long.get().then(|| {
                let is_open = open.get();
                crate::ui::controls::ghost_button(
                    theme,
                    if is_open { "收起" } else { "展开" },
                    Some(if is_open {
                        Icon::ChevronUp
                    } else {
                        Icon::ChevronRight
                    }),
                    move || open.update(|v| *v = !*v),
                )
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

#[test]
fn one_question_and_receipt_across_independent_ledgers() {
    use crate::rpc::matter::{decode_matter_events, merge_matter_events};
    let host = Host {
        name: "Bot".into(),
        avatar: BotAvatarSpec::global_peer(),
        approvals: vec![],
    };
    let mut d = Detail {
        decision_source: serde_json::from_value(json!({"gateId":"g","status":"open","questions":[{"questionId":"q","prompt":"Choose"}]})).unwrap(),
        ..Default::default()
    };
    let ev = |raw: serde_json::Value| {
        let mut v = raw;
        if v.get("ok").is_none() {
            v["ok"] = json!(true);
        }
        decode_matter_events(serde_json::from_value(v).unwrap())
    };
    d.open_gate = crate::rpc::matter::decode_gate(&d.decision_source, "m");
    merge_matter_events(
        &mut d,
        ev(json!({"activityPage":{"items":[
        {"activityId":"ask-hash","kind":"decision_asked","payload":{"gateId":"g"}}]}})),
    );
    merge_matter_events(
        &mut d,
        ev(json!({"events":[
        {"eventId":"g","kind":"needs_you","blocking":true,"payload":{"gateId":"g"}}]})),
    );
    assert!(matches!(
        rows(&d, &host).as_slice(),
        [Row {
            kind: Kind::Decision(_),
            ..
        }]
    ));
    d.open_gate = None;
    merge_matter_events(
        &mut d,
        ev(json!({"events":[
        {"eventId":"r","kind":"owner_reply","replyTo":"g","body":"Choice","payload":{"gateId":"g"}}]})),
    );
    merge_matter_events(
        &mut d,
        ev(json!({"activityPage":{"items":[
        {"activityId":"reply-hash","kind":"decision_answered","body":"Choice","payload":{"gateId":"g"}}]}})),
    );
    assert!(
        matches!(rows(&d,&host).as_slice(), [Row{kind:Kind::Event(e),..}] if e.kind=="decision_answered" && e.body=="Choice" && !e.blocking)
    );
}

#[test]
fn jump_threshold_is_strict_and_overscroll_is_clamped() {
    for gap in [0., 40., 80., 81.] {
        assert_eq!(jump_visible(500., 300., 200. - gap), gap > 80.);
    }
    assert!(!jump_visible(100., 300., -300.));
    assert!(!jump_visible(400., 300., 120.));
}

#[test]
fn exact_success_only_and_no_collapsing_owner_notes_or_blockers() {
    let d = Detail {
        runs: vec![MatterRunItem {
            run_id: "a".into(),
            state: "completed".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    for (kind, actor, body, facts, hide) in [
        (
            "run_started",
            "host",
            "Run started.",
            json!({"runId":"a"}),
            true,
        ),
        (
            "run_started",
            "owner",
            "Run started.",
            json!({"runId":"a"}),
            false,
        ),
        ("run_started", "host", "Extra", json!({"runId":"a"}), false),
        ("run_started", "host", "", json!({"runId":"b"}), false),
        (
            "run_settled",
            "host",
            "",
            json!({"runId":"a","ref":"result"}),
            true,
        ),
        ("run_settled", "host", "", json!({"ref":"unknown"}), false),
        (
            "run_settled",
            "host",
            "",
            json!({"runId":"a","state":"cancelled"}),
            false,
        ),
        (
            "run_settled",
            "host",
            "",
            json!({"runId":"a","reason":"failed"}),
            false,
        ),
        (
            "status_changed",
            "host",
            "",
            json!({"runId":"a","from":"completed","to":"completed"}),
            true,
        ),
        (
            "status_changed",
            "host",
            "",
            json!({"runId":"a","state":"blocked"}),
            false,
        ),
        (
            "status_changed",
            "host",
            "",
            json!({"runId":"a","state":"effect_unknown"}),
            false,
        ),
    ] {
        let view: peer_contract::responses::MatterChanges = serde_json::from_value(
            json!({"ok":true,"events":[{"kind":kind,"authorRole":actor,"body":body,"payload":facts}]}),
        )
        .unwrap();
        let ev = crate::rpc::decode_matter_events(view).remove(0);
        assert_eq!(covered(&ev, &d), hide, "{ev:?}");
        if facts["state"] == "blocked" {
            assert_eq!(ev.body, "执行受阻");
        }
        if actor == "owner" {
            assert_eq!(ev.body, body);
        }
    }
}

#[test]
fn legacy_host_transitions_fold_only_with_their_run_and_keep_the_spec() {
    let d = Detail {
        runs: vec![MatterRunItem {
            run_id: "r".into(),
            session_id: "s".into(),
            result_id: Some("result".into()),
            state: "settled".into(),
            host_status: Some("result_ready".into()),
            ..Default::default()
        }],
        activities: crate::rpc::decode_matter_events(serde_json::from_value(json!({"ok":true,"events":[
            {"seq":1,"kind":"run_started","authorRole":"host","body":"开始执行","artifactPath":"runs/r/spec.md","payload":{"runId":"r","sessionId":"s","executionContract":{},"contractDigest":"hash"}},
            {"seq":2,"kind":"status_changed","actorKind":"host","payload":{"runId":"r","previousState":"queued","previousHostStatus":"queued","from":"queued","to":"running","hostStatus":"running","state":"running"}},
            {"seq":3,"kind":"status_changed","actorKind":"host","runId":"r","body":"进行中"},
            {"seq":4,"kind":"run_settled","actorKind":"host","body":"执行结束","payload":{"ref":"result"}},
            {"seq":5,"kind":"reply","authorRole":"owner","runId":"r","body":"进行中"},
            {"seq":6,"kind":"run_started","authorRole":"host","body":"开始执行","artifactPath":"other.md","runId":"r"},
            {"seq":7,"kind":"status_changed","actorKind":"host","runId":"r","body":"进行中","payload":{"reason":"approval"}},
            {"seq":8,"kind":"decision_answered","authorRole":"owner","body":"继续"},
            {"seq":9,"kind":"status_changed","actorKind":"host","runId":"r","body":"进行中","blocking":true},
            {"seq":10,"kind":"run_settled","actorKind":"host","body":"执行结束","payload":{"ref":"other"}}
        ]})).unwrap()),
        ..Default::default()
    };
    let host = Host {
        name: String::new(),
        avatar: BotAvatarSpec::global_peer(),
        approvals: vec![],
    };
    assert_eq!(d.activities.len(), 10);
    assert_eq!(
        d.activities
            .iter()
            .filter(|e| covered(e, &d))
            .map(|e| e.seq)
            .collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
    assert_eq!(
        d.activities[0].artifact_path.as_deref(),
        Some("runs/r/spec.md")
    );
    let visible = rows(&d, &host);
    assert!(
        visible
            .iter()
            .any(|row| matches!(row.kind, Kind::Run(_, false)))
    );
    assert_eq!(
        visible
            .iter()
            .filter(|r| matches!(r.kind, Kind::Event(_)))
            .count(),
        6
    );
}
