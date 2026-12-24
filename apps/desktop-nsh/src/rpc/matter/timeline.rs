//! The activity ledger and the collaboration bus have independent cursors.
//! Match exact event references, never infer actor or decisions from prose.
use super::*;
use peer_contract::responses::{EventDetail, MatterChanges, MatterEvent, MatterView};

fn title(kind: &str, zh: bool) -> Option<&'static str> {
    let (cn, en) = match kind {
        "created" | "matter_created" => ("建立任务书", "Matter created"),
        "delivered" | "matter_delivered" => ("验收结项", "Delivered"),
        "reopened" | "matter_reopened" => ("重开任务书", "Reopened"),
        "cancelled" | "matter_cancelled" => ("取消任务书", "Cancelled"),
        "comment" | "matter_comment" => ("备注", "Note"),
        "matter_thread_message" => ("会话消息", "Thread message"),
        "worker_coordination" => ("协同记录", "Coordination"),
        "matter_reviewed" => ("验收记录", "Review"),
        "deliverable_linked" => ("关联交付物", "Deliverable linked"),
        "matter_force_closed" => ("手动结案", "Manually closed"),
        "external_linked" => ("关联外部资源", "External link added"),
        "matter_waiting" => ("等待外部结果", "Waiting for a result"),
        "external_progress" | "progress" => ("进展", "Progress"),
        "brief_updated" => ("更新约定", "Brief updated"),
        "status_changed" => ("更新状态", "Status updated"),
        "run_dispatch_rejected" => ("未能派发执行", "Dispatch rejected"),
        "run_settled" => ("执行结束", "Run finished"),
        "run_dispatched" => ("派发执行", "Dispatched"),
        "run_retried" | "retry" => ("重试执行", "Retried"),
        "worktree_created" | "worktree_attached" => ("挂载工作树", "Attached worktree"),
        "wait_created" | "wait_armed" => ("开始守望", "Watching"),
        "wait_fired" | "wait_completed" => ("守望结束", "Watch finished"),
        "recovered" | "run_recovered" => ("恢复执行", "Resumed"),
        "run_started" => ("开始执行", "Run started"),
        "question" => ("提问", "Question"),
        "reply" => ("回复", "Reply"),
        "decision_asked" | "needs_you" | "decision_requested" => {
            ("需要你决定", "Decision requested")
        }
        "owner_reply" | "decision_answered" => ("你的决定", "Your decision"),
        "submission" => ("提交结果", "Submission"),
        "revision_request" => ("提出修改", "Revision requested"),
        "handoff_run" => ("交接执行", "Handoff"),
        "resolution" => ("结项", "Resolution"),
        _ => return None,
    };
    Some(if zh { cn } else { en })
}

pub(super) fn actor(raw: &str, zh: bool) -> &'static str {
    let (cn, en) = match raw {
        "user" | "owner" | "你" => ("你", "You"),
        "worker" | "执行助手" => ("子 Agent", "Worker"),
        "parent_bot" | "main_bot" | "agent" | "bot" | "助手" => ("助手", "Assistant"),
        _ => ("系统", "System"),
    };
    if zh { cn } else { en }
}

impl MatterCollaborationEvent {
    pub fn caption(&self, zh: bool) -> String {
        let actor = actor(&self.actor_label, zh);
        match title(&self.kind, zh) {
            Some(t) if title(&self.kind, true) != Some(self.body.as_str()) => {
                format!("{actor} · {t}")
            }
            _ => actor.into(),
        }
    }

    pub fn text(&self, zh: bool) -> &str {
        if title(&self.kind, true) == Some(self.body.as_str()) {
            title(&self.kind, zh).unwrap_or(&self.body)
        } else {
            &self.body
        }
    }
}

pub(super) fn decode_events_slice(
    rows: &[MatterEvent],
    matter_title: Option<&str>,
) -> Vec<MatterCollaborationEvent> {
    let mut out = Vec::new();
    for ev in rows {
        let payload = ev.payload.as_ref();
        let mut kind = ev.kind.as_deref().unwrap_or("comment");
        if kind == "run_dispatched" && payload.and_then(|p| p.state.as_deref()) == Some("rejected")
        {
            kind = "run_dispatch_rejected";
        }
        let gate = payload
            .and_then(|p| p.gate_id.as_deref())
            .filter(|id| !id.is_empty());
        if gate.is_some() {
            kind = match kind {
                "needs_you" => "decision_asked",
                "owner_reply" => "decision_answered",
                other => other,
            };
        }
        if matches!(
            kind,
            "reservation_failed" | "execution_unknown" | "effect_unknown"
        ) {
            kind = "status_changed";
        }
        let Some(label) = title(kind, true) else {
            continue;
        };
        let seq = ev.seq.unwrap_or_default();
        let activity_id = ev
            .event_id
            .as_deref()
            .or_else(|| payload.and_then(|p| p.event_id.as_deref()))
            .or(ev.activity_id.as_deref())
            .or(ev.id.as_deref())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("activity-{seq}"));
        let activity_id = match (gate, kind) {
            (Some(id), "decision_asked") => id.to_owned(),
            (Some(id), "decision_answered") => format!("gate-answer:{id}"),
            _ => activity_id,
        };
        let role = ev
            .author_role
            .as_deref()
            .or(ev.actor_kind.as_deref())
            .or(ev.actor_label.as_deref())
            .unwrap_or("system");
        let mut body = [
            ev.body.as_deref(),
            ev.summary.as_deref(),
            payload.and_then(|p| p.body.as_deref()),
            payload.and_then(|p| p.question.as_deref()),
            payload.and_then(|p| p.answer.as_deref()),
            payload.and_then(|p| p.summary.as_deref()),
            payload.and_then(|p| p.title.as_deref()),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .to_owned();
        if body.is_empty() && matches!(kind, "created" | "matter_created") {
            body = matter_title.unwrap_or_default().trim().into();
        }
        let must_fix = payload.and_then(|p| p.must_fix.clone()).unwrap_or_default();
        for note in must_fix.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(note);
        }
        let evidence_refs = payload
            .and_then(|p| p.evidence_refs.clone())
            .or_else(|| ev.evidence_refs.clone())
            .unwrap_or_default();
        let closing_blockers = blockers(
            payload
                .and_then(|p| p.closing_blockers.clone())
                .or_else(|| ev.closing_blockers.clone()),
        );
        let raw_body = (!body.is_empty()).then(|| body.clone());
        if role == "host" && kind == "run_started" && body == "Run started." {
            body.clear();
        }
        if body.is_empty() && kind == "status_changed" {
            body = match ev.kind.as_deref() {
                Some("reservation_failed") => "执行失败",
                Some("execution_unknown" | "effect_unknown") => "执行结果未知",
                _ if payload.and_then(|p| p.cancel_settling) == Some(true) => "正在取消",
                _ => "",
            }
            .into();
            if body.is_empty()
                && let Some(p) = payload
                && let Some(state) = [
                    p.reason.as_deref(),
                    p.to_status.as_deref(),
                    p.status.as_deref(),
                    p.state.as_deref(),
                    p.to.as_deref(),
                ]
                .into_iter()
                .flatten()
                .find(|s| !s.is_empty())
            {
                body = match state {
                    "blocked" => "执行受阻",
                    "waiting" => "等待中",
                    "running" | "in_progress" => "进行中",
                    "cancelled" => "已取消",
                    "failed" | "reservation_failed" => "执行失败",
                    "effect_unknown" | "execution_unknown" => "执行结果未知",
                    "pending" => "待处理",
                    "completed" => "已完成",
                    other => other,
                }
                .into();
            }
        }
        if body.is_empty() {
            body = label.into();
        }
        out.push(MatterCollaborationEvent {
            actor: role.into(),
            raw_body,
            facts: payload.cloned().unwrap_or_default(),
            reply_to: ev.reply_to.clone().or_else(|| {
                (kind == "decision_answered")
                    .then(|| gate.map(str::to_owned))
                    .flatten()
            }),
            run_id: ev
                .run_id
                .clone()
                .or_else(|| payload.and_then(|p| p.run_id.clone())),
            blocking: ev.blocking == Some(true),
            artifact_path: ev
                .artifact_path
                .clone()
                .or_else(|| payload.and_then(|p| p.report_path.clone())),
            must_fix,
            seq,
            activity_id,
            kind: kind.into(),
            actor_label: actor(role, true).into(),
            body,
            created_at: ev
                .created_at
                .clone()
                .or_else(|| ev.occurred_at.clone())
                .or_else(|| ev.at.clone())
                .unwrap_or_default(),
            evidence_refs,
            closing_blockers,
        });
    }
    out
}

pub(super) fn decode_view_events(raw: &MatterView) -> Vec<MatterCollaborationEvent> {
    let rows = raw
        .activity_page
        .as_ref()
        .and_then(|p| p.items.as_deref())
        .filter(|a| !a.is_empty())
        .or(raw.activities.as_deref())
        .or(raw.events.as_deref())
        .unwrap_or_default();
    decode_events_slice(rows, raw.matter.as_ref().and_then(|m| m.title.as_deref()))
}

pub fn decode_matter_events(raw: MatterChanges) -> Vec<MatterCollaborationEvent> {
    let rows = raw.activities.or(raw.events).unwrap_or_default();
    decode_events_slice(&rows, None)
}

fn merge_facts(dst: &mut EventDetail, src: EventDetail) {
    macro_rules! keep {
        ($($f:ident),* $(,)?) => {
            $(if src.$f.is_some() { dst.$f = src.$f; })*
        };
    }
    keep!(
        run_id,
        session_id,
        origin,
        target_revision,
        body,
        summary,
        title,
        question,
        answer,
        event_id,
        gate_id,
        request_id,
        answer_receipt_id,
        must_fix,
        report_path,
        state,
        reason,
        to_status,
        status,
        to,
        from,
        previous_state,
        previous_host_status,
        host_status,
        cancel_settling,
        evidence_refs,
        closing_blockers,
        detail_markdown,
        force_reason,
        contract_digest,
        parent_contract_digest,
        previous_run_id,
        result_ref,
    );
}

pub(crate) fn merge(detail: &mut MatterDetailSnapshot, incoming: Vec<MatterCollaborationEvent>) {
    for ev in incoming {
        if let Some(existing) = detail
            .activities
            .iter_mut()
            .find(|v| v.activity_id == ev.activity_id)
        {
            if !ev.body.is_empty() {
                existing.body = ev.body;
            }
            if existing.created_at.is_empty() {
                existing.created_at = ev.created_at;
            }
            existing.kind = ev.kind;
            existing.reply_to = ev.reply_to.or(existing.reply_to.take());
            existing.artifact_path = ev.artifact_path.or(existing.artifact_path.take());
            existing.run_id = ev.run_id.or(existing.run_id.take());
            existing.blocking |= ev.blocking;
            if !ev.must_fix.is_empty() {
                existing.must_fix = ev.must_fix;
            }
            if !ev.closing_blockers.is_empty() {
                existing.closing_blockers = ev.closing_blockers;
            }
            existing.actor_label = ev.actor_label;
            existing.actor = ev.actor;
            if ev.raw_body.is_some() {
                existing.raw_body = ev.raw_body;
            }
            merge_facts(&mut existing.facts, ev.facts);
            for r in ev.evidence_refs {
                if !existing.evidence_refs.contains(&r) {
                    existing.evidence_refs.push(r);
                }
            }
        } else {
            detail.activities.push(ev);
        }
    }
    detail.activities.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.seq.cmp(&a.seq))
    });
}
