//! The activity ledger and the collaboration bus have independent cursors.
//! Match exact event references, never infer actor or decisions from prose.
use super::*;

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
        "worker" | "执行助手" => ("执行助手", "Worker"),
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

pub fn decode_matter_events(raw: &Value) -> Vec<MatterCollaborationEvent> {
    let rows = raw["activityPage"]["items"]
        .as_array()
        .filter(|a| !a.is_empty())
        .or_else(|| raw["activities"].as_array())
        .or_else(|| raw["events"].as_array())
        .or_else(|| raw["items"].as_array());
    let mut out = Vec::new();
    for ev in rows.into_iter().flatten() {
        let payload = &ev["payload"];
        let mut kind = ev["kind"].as_str().unwrap_or("comment");
        if kind == "run_dispatched" && payload["state"] == "rejected" {
            kind = "run_dispatch_rejected";
        }
        // One gate is mirrored in both ledgers with different activity/event IDs.
        // Only a structured gate reference can coalesce that pair.
        let gate = payload["gateId"].as_str().filter(|id| !id.is_empty());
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
        let seq = ev["seq"].as_i64().unwrap_or_default();
        let activity_id = [
            &ev["eventId"],
            &payload["eventId"],
            &ev["activityId"],
            &ev["id"],
        ]
        .into_iter()
        .find_map(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("activity-{seq}"));
        let activity_id = match (gate, kind) {
            (Some(id), "decision_asked") => id.to_owned(),
            (Some(id), "decision_answered") => format!("gate-answer:{id}"),
            _ => activity_id,
        };
        let role = [&ev["authorRole"], &ev["actorKind"], &ev["actorLabel"]]
            .into_iter()
            .find_map(Value::as_str)
            .unwrap_or("system");
        let mut body = [
            &ev["body"],
            &ev["summary"],
            &payload["body"],
            &payload["question"],
            &payload["answer"],
            &payload["summary"],
            &payload["title"],
            &payload["message"]["content"],
        ]
        .into_iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .to_owned();
        if body.is_empty() && matches!(kind, "created" | "matter_created") {
            body = raw["matter"]["title"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .into();
        }
        for note in payload["mustFix"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(note);
        }
        let evidence_refs = payload["evidenceRefs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let closing_blockers = decode_blockers_array(
            payload
                .get("closingBlockers")
                .or_else(|| ev.get("closingBlockers")),
        );
        let raw_body = (!body.is_empty()).then(|| body.clone());
        if role == "host" && kind == "run_started" && body == "Run started." {
            body.clear();
        }
        if body.is_empty() && kind == "status_changed" {
            body = match ev["kind"].as_str() {
                Some("reservation_failed") => "执行失败",
                Some("execution_unknown" | "effect_unknown") => "执行结果未知",
                _ if payload["cancelSettling"] == true => "正在取消",
                _ => "",
            }
            .into();
            for key in ["reason", "toStatus", "status", "state", "to"] {
                if !body.is_empty() {
                    break;
                }
                if let Some(state) = payload[key].as_str().filter(|s| !s.is_empty()) {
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
                    break;
                }
            }
        }
        if body.is_empty() {
            body = label.into();
        }
        out.push(MatterCollaborationEvent {
            actor: role.into(),
            raw_body,
            facts: payload.clone(),
            reply_to: ev["replyTo"]
                .as_str()
                .or(if kind == "decision_answered" {
                    gate
                } else {
                    None
                })
                .map(str::to_owned),
            run_id: ev["runId"]
                .as_str()
                .or(payload["runId"].as_str())
                .map(str::to_owned),
            blocking: ev["blocking"] == true,
            artifact_path: ev["artifactPath"]
                .as_str()
                .or(payload["reportPath"].as_str())
                .map(str::to_owned),
            must_fix: payload["mustFix"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            seq,
            activity_id,
            kind: kind.into(),
            actor_label: actor(role, true).into(),
            body,
            created_at: ev["createdAt"]
                .as_str()
                .or(ev["occurredAt"].as_str())
                .unwrap_or_default()
                .into(),
            evidence_refs,
            closing_blockers,
        });
    }
    out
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
            if let Some(facts) = ev.facts.as_object() {
                if let Some(old) = existing.facts.as_object_mut() {
                    old.extend(facts.clone())
                } else {
                    existing.facts = ev.facts;
                }
            }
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

#[test]
fn older_activity_and_event_keep_decisions_and_handoff_metadata() {
    use serde_json::json;
    let mut d = MatterDetailSnapshot::default();
    merge(
        &mut d,
        decode_matter_events(
            &json!({"activityPage":{"items":[{"eventId":"a","seq":1,"kind":"decision_asked","body":"which?"}]}}),
        ),
    );
    merge(
        &mut d,
        decode_matter_events(
            &json!({"events":[{"eventId":"b","seq":2,"kind":"revision_request","replyTo":"a","blocking":true,"runId":"r","payload":{"mustFix":["fix"],"evidenceRefs":["proof"],"reportPath":"report.md"}}]}),
        ),
    );
    assert_eq!(d.activities.len(), 2);
    let e = &d.activities[0];
    assert!(e.blocking);
    assert_eq!(e.reply_to.as_deref(), Some("a"));
    assert_eq!(e.run_id.as_deref(), Some("r"));
    assert_eq!(e.artifact_path.as_deref(), Some("report.md"));
    assert_eq!(e.must_fix, ["fix"]);
    assert_eq!(e.evidence_refs, ["proof"]);
    assert_eq!(d.activities[1].kind, "decision_asked");
}
