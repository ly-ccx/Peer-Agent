use super::{Result, VNextError as Error, context::digest, db};
use peer_protocol::projection::*;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::collections::BTreeMap;

/// A host-authorized main conversation. Other surfaces must never construct this binding.
#[derive(Clone, Copy)]
pub struct Main<'a> {
    pub workspace: &'a str,
    pub bot: &'a str,
    pub logical: &'a str,
}
pub struct Feed<'a> {
    pub scope: Main<'a>,
    pub source: &'static str,
    pub watermark: u64,
    pub events: Vec<QuietRailProjection>,
}
fn display(zh: &str, en: &str) -> ProjectionDisplay {
    ProjectionDisplay {
        zh: zh.into(),
        en: en.into(),
    }
}
fn decode<T: DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_str(s).map_err(|_| Error::Incompatible)
}
fn state<T: DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_value(json!(s)).map_err(|_| Error::Incompatible)
}
pub fn semantic(
    n: u64,
    o: Option<ProjectionOutcome>,
    v: ProjectionStatus,
    f: FinalizationState,
    t: TimelineState,
) -> (String, ProjectionDisplay) {
    use FinalizationState as F;
    use ProjectionOutcome as O;
    use ProjectionStatus as V;
    use TimelineState as T;
    let (code, zh, en) = match (o, v, f, t) {
        (None, ..) => ("in_progress", "任务进行中", "Task in progress"),
        (Some(O::Failed), ..) => ("run_failed", "执行失败", "Run failed"),
        (Some(O::Cancelled), ..) => ("cancelled", "已取消", "Cancelled"),
        (Some(O::Interrupted), ..) => ("interrupted", "执行中断", "Run interrupted"),
        (Some(O::Unknown), ..) | (_, _, F::Unknown, _) | (_, _, _, T::Unknown) => {
            ("reconcile", "执行结果待对账", "Reconciliation required")
        }
        (_, _, _, T::DeadLetter) => ("delivery_failed", "回执入轴失败", "Receipt delivery failed"),
        (_, _, F::Superseded, _) => ("superseded", "已由后续任务接替", "Replaced by a successor"),
        (_, _, F::Failed, _) => (
            "finalization_failed",
            "已执行完成，主机器人收尾暂不可用",
            "Run finished, finalization unavailable",
        ),
        (_, V::Rejected | V::Blocked, F::Completed, T::Acked) => (
            "verification_failed_delivered",
            "核对未通过，已汇报结果",
            "Verification failed, receipt delivered",
        ),
        (_, V::Blocked, _, _) => (
            "verification_blocked",
            "执行结束，核对未通过",
            "Run finished, verification blocked",
        ),
        (_, V::Rejected, _, _) => ("verification_rejected", "核对未通过", "Verification failed"),
        (_, V::InfraUnavailable, _, _) => (
            "verification_unavailable",
            "核验服务暂不可用",
            "Verification unavailable",
        ),
        (_, _, F::NoReply, _) => ("no_reply", "已完成，无需回复", "Finished without a reply"),
        (_, _, F::Completed, T::Acked) => ("delivered", "已汇报结果", "Receipt delivered"),
        (_, _, F::Completed, _) => ("delivery_pending", "回执待送达", "Receipt pending"),
        (_, V::Pending, _, _) => (
            "verification_pending",
            "执行结束，待核对",
            "Run finished, awaiting verification",
        ),
        (_, V::Unknown, _, _) => (
            "verification_unknown",
            "核对结果待确认",
            "Verification unconfirmed",
        ),
        (_, V::Skipped, _, _) => (
            "verification_skipped",
            "已跳过核对，待收尾",
            "Verification skipped, finalization pending",
        ),
        (_, V::Passed, _, _) => (
            "verified",
            "核对通过，待收尾",
            "Verified, finalization pending",
        ),
    };
    (
        code.into(),
        display(&format!("#{n} {zh}"), &format!("#{n} {en}")),
    )
}
fn action(
    subject: ActionSubject,
    id: &str,
    version: i64,
    kind: &str,
    priority: u64,
    zh: &str,
    en: &str,
) -> NeedsYouActionProjection {
    NeedsYouActionProjection {
        action_id: format!("{kind}-{id}"),
        subject,
        version: version as u64,
        kind: kind.into(),
        display: display(zh, en),
        target: id.into(),
        enabled: true,
        blocked_reason: None,
        priority,
    }
}
fn verification(r: Option<&db::ResultRecord>) -> Result<ProjectionVerification> {
    use ProjectionStatus as Status;
    let status = state(r.map_or("pending", |x| &x.verification_status))?;
    if let Some(x) = r {
        let value: serde_json::Value = decode(&x.verification_json)?;
        let fields = value.as_object().ok_or(Error::Incompatible)?;
        if ["l1", "deliveryValidity", "reasonCodes"]
            .iter()
            .any(|key| fields.contains_key(*key))
        {
            let v: ProjectionVerification =
                serde_json::from_value(value).map_err(|_| Error::Incompatible)?;
            if v.status != status || v.l1 == GateState::Blocked && v.l2.is_some() {
                return Err(Error::Incompatible);
            }
            return Ok(v);
        }
    }
    // Wave 3A preserved the entire execution evidence here. Only the status
    // column represents an admitted verdict; never expose evidence fields.
    let l2 = match status {
        Status::Passed => Some(ReviewState::Passed),
        Status::Rejected => Some(ReviewState::Rejected),
        Status::InfraUnavailable => Some(ReviewState::InfraUnavailable),
        Status::Skipped => Some(ReviewState::Skipped),
        Status::Blocked | Status::Pending | Status::Unknown => None,
    };
    let (l1, delivery_validity) = match status {
        Status::Blocked => (GateState::Blocked, ProjectionValidity::Incomplete),
        Status::Pending | Status::Unknown => (GateState::Pending, ProjectionValidity::Missing),
        _ => (GateState::Passed, ProjectionValidity::Valid),
    };
    Ok(ProjectionVerification {
        status,
        delivery_validity,
        l1,
        l2,
        reason_codes: vec![],
    })
}

fn failure(raw: Option<&str>, legacy: impl FnOnce() -> Result<FailureV1>) -> Result<FailureV1> {
    if let Some(raw) = raw {
        let value: serde_json::Value = decode(raw)?;
        let fields = value.as_object().ok_or(Error::Incompatible)?;
        // retryable also occurs on legacy queue entries.
        if [
            "subject",
            "failureStage",
            "causeCode",
            "diagnosticId",
            "helperLookupSource",
            "helperExitKind",
            "helperExists",
            "userSafeMessage",
            "providerRef",
        ]
        .iter()
        .any(|k| fields.contains_key(*k))
        {
            return serde_json::from_value(value).map_err(|_| Error::Incompatible);
        }
    }
    legacy()
}

fn historical_failure(
    subject: FailureSubjectV1,
    stage: FailureStage,
    cause: CauseCode,
    retryable: bool,
    safe: Option<&str>,
) -> Result<FailureV1> {
    // Projection reads must not mint a new diagnostic ID on every refresh.
    let id = digest(json!([subject, stage, cause]).to_string());
    let zh = safe != Some(user_safe_message(stage, cause, false));
    serde_json::from_value(json!({
        "subject":subject,"failureStage":stage,"causeCode":cause,
        "helperLookupSource":HelperLookupSource::None,"helperExists":null,"helperExitKind":null,
        "durationMs":0,"retryable":retryable,"diagnosticId":id,
        "userSafeMessage":user_safe_message(stage,cause,zh)
    }))
    .map_err(|_| Error::Incompatible)
}

fn attempt_failure(a: &db::AttemptRecord) -> Result<FailureV1> {
    failure(a.diagnostic_json.as_deref(), || {
        let stage = a
            .failure_stage
            .as_deref()
            .and_then(|s| state(s).ok())
            .unwrap_or(FailureStage::ModelLoad);
        let cause = a
            .failure_cause_code
            .as_deref()
            .and_then(|s| state(s).ok())
            .unwrap_or(CauseCode::Unknown);
        historical_failure(
            FailureSubjectV1::Attempt {
                attempt_id: a.attempt_id.clone(),
            },
            stage,
            cause,
            a.retryable != 0,
            a.user_safe_message.as_deref(),
        )
    })
}
fn item(
    s: &db::BotProjectionDbSnapshot,
    m: &db::MatterRecord,
    actions: &mut Vec<NeedsYouActionProjection>,
) -> Result<MatterProjectionV2> {
    let run = s.runs.iter().find(|r| {
        r.matter_id == m.matter_id && m.active_run_id.as_ref().is_none_or(|id| id == &r.run_id)
    });
    let r = s.results.iter().find(|r| {
        r.matter_id == m.matter_id && m.active_run_id.as_ref().is_none_or(|id| id == &r.run_id)
    });
    let verification = verification(r)?;
    let status = state(r.map_or("pending", |r| &r.finalization_status))?;
    let finalization = ProjectionFinalization {
        status,
        reply_ref: r.and_then(|r| r.finalization_reply_message_id.clone()),
        summary: r.and_then(|r| r.finalization_summary.clone()),
        failure: r
            .filter(|_| status == FinalizationState::Failed)
            .map(|x| {
                failure(x.finalization_error_json.as_deref(), || {
                    // Imported results can predate settled mail. Zero is outside the one-based mailbox.
                    let mail_seq = s
                        .mailbox
                        .iter()
                        .find(|b| b.run_id == x.run_id && b.epoch == x.epoch && b.kind == "settled")
                        .map_or(0, |b| b.seq as u64);
                    historical_failure(
                        FailureSubjectV1::ResultMail {
                            result_id: x.result_id.clone(),
                            mail_seq,
                        },
                        FailureStage::ModelLoad,
                        CauseCode::Unknown,
                        false,
                        None,
                    )
                })
            })
            .transpose()?,
    };
    let timeline = ProjectionTimeline {
        status: state(r.map_or("none", |r| &r.timeline_delivery_status))?,
        message_id: r.and_then(|r| r.timeline_message_id.clone()),
        read_at: None,
    };
    let execution_outcome = r.map(|r| state(&r.execution_outcome)).transpose()?;
    let (semantic_code, display) = semantic(
        m.number as u64,
        execution_outcome,
        verification.status,
        finalization.status,
        timeline.status,
    );
    let start = actions.len();
    for g in s
        .gates
        .iter()
        .filter(|g| g.matter_id == m.matter_id && g.status == "open")
    {
        actions.push(action(
            ActionSubject::Gate {
                gate_id: g.gate_id.clone(),
            },
            &g.gate_id,
            g.version,
            "decision_gate",
            0,
            "需要拍板",
            "Decision required",
        ));
    }
    if let Some(x) = r {
        let id = &x.result_id;
        let mut add = |kind, p, zh, en| {
            actions.push(action(
                ActionSubject::Result {
                    result_id: id.clone(),
                },
                id,
                x.version,
                kind,
                p,
                zh,
                en,
            ))
        };
        if finalization.status == FinalizationState::Unknown
            || timeline.status == TimelineState::DeadLetter
            || s.mailbox
                .iter()
                .any(|b| b.run_id == x.run_id && b.state == "unknown")
        {
            add("reconcile", 1, "核对执行效果", "Reconcile effects")
        }
        if finalization.status == FinalizationState::Failed {
            add("retry_finalization", 2, "重试收尾", "Retry finalization")
        }
        if x.needs_user_action_kind.as_deref() == Some("candidate_review") {
            add("candidate_review", 3, "审阅候选", "Review candidate")
        }
    }
    Ok(MatterProjectionV2 {
        matter_id: m.matter_id.clone(),
        number: m.number as u64,
        brief_revision: m.brief_revision as u64,
        run_id: run
            .map(|x| x.run_id.clone())
            .or_else(|| m.active_run_id.clone()),
        epoch: run.map(|x| x.epoch as u64),
        result_id: r.map(|x| x.result_id.clone()),
        version: r.map_or(m.revision, |r| r.version) as u64,
        execution_outcome,
        verification,
        finalization,
        timeline,
        resource_availability: s
            .resources
            .iter()
            .find(|x| run.is_some_and(|r| x.run_id == r.run_id))
            .map_or("unknown".into(), |x| x.worktree_cleanup_state.clone()),
        action_ids: actions[start..]
            .iter()
            .map(|a| a.action_id.clone())
            .collect(),
        semantic_code,
        display,
    })
}
pub fn read(
    k: &db::MatterKernelV10,
    main: Main<'_>,
    q: &ReadProjectionV1Request,
    feeds: Vec<Feed<'_>>,
) -> Result<ReadProjectionV1Response> {
    let scope = (main.workspace, main.bot, main.logical);
    if scope
        != (
            q.workspace_id.as_str(),
            q.bot_id.as_str(),
            q.logical_conversation_id.as_str(),
        )
    {
        return Err(Error::PermissionDenied);
    }
    if !(1..=512).contains(&q.limit) {
        return Err(Error::Incompatible);
    }
    let s = k
        .read_bot_projection_snapshot(
            main.workspace,
            main.bot,
            main.logical,
            q.after_seq
                .map(i64::try_from)
                .transpose()
                .map_err(|_| Error::Incompatible)?,
            512,
        )
        .map_err(|e| match e {
            db::Error::Fenced => Error::PermissionDenied,
            e => e.into(),
        })?;
    let mut source_watermarks = BTreeMap::new();
    let mut rail = vec![];
    for feed in feeds {
        if (feed.scope.workspace, feed.scope.bot, feed.scope.logical) != scope
            || !matches!(feed.source, "bot_bus" | "event_waits" | "quiet_turn")
            || source_watermarks
                .insert(feed.source.to_owned(), feed.watermark)
                .is_some()
        {
            return Err(Error::PermissionDenied);
        }
        for mut e in feed.events {
            e.source = feed.source.into();
            e.folded_into_message_id = None;
            rail.push(e)
        }
    }
    let mut actions = vec![];
    if s.writer_mode == db::WorkspaceMode::Paused && !s.quarantine_reasons.is_empty() {
        let mut a = action(
            ActionSubject::Gate {
                gate_id: "workspace-quarantine".into(),
            },
            "workspace",
            s.generation,
            "quarantine",
            1,
            "工作区隔离，只读对账",
            "Workspace quarantined, read-only reconciliation",
        );
        a.enabled = false;
        a.blocked_reason = Some(s.quarantine_reasons.join(", "));
        actions.push(a)
    }
    let mut items = vec![];
    for m in &s.matters {
        let x = item(&s, m, &mut actions)?;
        if let Some(id) = &x.result_id {
            rail.push(QuietRailProjection {
                event_id: format!("result-{id}"),
                source: "matter".into(),
                sort_key: s
                    .results
                    .iter()
                    .find(|r| r.result_id == *id)
                    .map_or(0, |r| r.ended_at as u64),
                result_id: Some(id.clone()),
                attempt_id: None,
                semantic_code: x.semantic_code.clone(),
                display: x.display.clone(),
                actor_label: m.owner_bot_id.clone(),
                folded_into_message_id: if x.timeline.status == TimelineState::Acked {
                    x.timeline.message_id.clone()
                } else {
                    None
                },
                deep_link: m.matter_id.clone(),
                pinned: !x.action_ids.is_empty(),
            })
        }
        items.push(x)
    }
    let mut attempts = vec![];
    for a in &s.attempts {
        let id = &a.attempt_id;
        let st = state(&a.state)?;
        let mut ids = vec![];
        let replacement = a
            .superseded_by_attempt_id
            .as_ref()
            .and_then(|id| s.attempts.iter().find(|x| x.attempt_id == *id));
        if replacement.is_none() && matches!(st, AttemptState::Failed | AttemptState::EffectUnknown)
        {
            let subject = ActionSubject::Attempt {
                attempt_id: id.clone(),
            };
            let mut act = if st == AttemptState::Failed {
                action(
                    subject,
                    id,
                    a.version,
                    "retry_attempt",
                    2,
                    "重试输入",
                    "Retry input",
                )
            } else {
                action(
                    subject,
                    id,
                    a.version,
                    "reconcile",
                    1,
                    "核对执行效果",
                    "Reconcile effects",
                )
            };
            act.enabled = st != AttemptState::Failed || a.retryable != 0;
            ids.push(act.action_id.clone());
            actions.push(act)
        }
        attempts.push(TurnAttemptProjection {
            input_id: a.input_id.clone(),
            attempt_id: id.clone(),
            parent_attempt_id: a.parent_attempt_id.clone(),
            superseded_by_attempt_id: a.superseded_by_attempt_id.clone(),
            replacement_state: replacement.map(|x| x.state.clone()),
            state: st,
            version: a.version as u64,
            failure: (st == AttemptState::Failed)
                .then(|| attempt_failure(a))
                .transpose()?,
            retryable: a.retryable != 0,
            message_id: a.timeline_message_id.clone(),
            action_ids: ids,
        })
    }
    actions.sort_by_key(|a| (a.priority, a.action_id.clone()));
    rail.sort_by_key(|a| (std::cmp::Reverse(a.sort_key), a.event_id.clone()));
    let tag = digest(json!([scope, s.generation, s.snapshot_seq, source_watermarks]).to_string());
    let mut reset = s.reset_required;
    let offset = match &q.cursor {
        None => 0,
        Some(c) => {
            let (prefix, o) = c.split_once(':').ok_or(Error::Incompatible)?;
            if prefix != tag {
                reset = true;
                0
            } else {
                o.parse::<usize>().map_err(|_| Error::Incompatible)?
            }
        }
    };
    let end = offset.saturating_add(q.limit as usize);
    let next_cursor = ([items.len(), attempts.len(), rail.len()]
        .into_iter()
        .any(|n| n > end))
    .then(|| format!("{tag}:{end}"));
    Ok(ReadProjectionV1Response {
        schema_version: VersionOne,
        generation: s.generation as u64,
        snapshot_seq: s.snapshot_seq as u64,
        logical_conversation_id: main.logical.into(),
        segment_no: s.segment_no.unwrap_or_default() as u64,
        source_watermarks,
        items: page(items, offset, end),
        attempts: page(attempts, offset, end),
        rail: page(rail, offset, end),
        actions,
        tombstones: vec![],
        next_cursor,
        reset_required: reset,
    })
}
fn page<T>(v: Vec<T>, start: usize, end: usize) -> Vec<T> {
    v.into_iter().take(end).skip(start).collect()
}
pub fn resolve_legacy_deep_link(
    k: &db::MatterKernelV10,
    main: Main<'_>,
    source: &str,
    message: &str,
    ordinal: Option<i64>,
) -> Result<db::LegacyAnchorResolution> {
    let anchor = k.resolve_legacy_anchor(main.workspace, main.bot, source, message, ordinal)?;
    if matches!(&anchor,db::LegacyAnchorResolution::Resolved{logical_conversation_id,..} if logical_conversation_id!=main.logical)
    {
        return Err(Error::PermissionDenied);
    }
    Ok(anchor)
}
pub fn read_archived_matter(
    reader: &db::legacy_archive::LegacyArchiveReader,
    main: Main<'_>,
    matter: &str,
    message: Option<&str>,
) -> Result<db::legacy_archive::LegacyThreadPage> {
    use db::legacy_archive::*;
    reader
        .read_legacy_matter_thread(
            &ArchiveScope {
                workspace_id: main.workspace.into(),
                bot_id: main.bot.into(),
            },
            matter,
            message,
            None,
            1,
        )
        .map_err(|e| match e {
            ArchiveError::Unauthorized => Error::PermissionDenied,
            _ => Error::SourceMissing,
        })
}

/// The directory previews the latest committed item on the registered L.
/// No Worker, detached conversation or archived M is eligible.
pub(crate) fn directory_head(
    home: &std::path::Path,
    profile: &crate::BotProfile,
) -> Option<(String, Option<serde_json::Value>)> {
    let bot = profile.registration_id.as_deref()?;
    if !profile.is_active() || !home.join(peer_store::matter::MATTER_DATABASE).is_file() {
        return None;
    }
    let k = db::MatterKernelV10::open_live(home).ok()?;
    let w = &profile.workspace_id;
    let l = k.logical_for_bot(w, bot).ok()??;
    let row = k
        .read_logical_timeline_page(w, &l, None, 1)
        .ok()?
        .messages
        .pop();
    let preview = row.and_then(|row| {
        let p = &row["payload"];
        let at = p["createdAt"].as_str()?;
        let mut msg = json!({"role":"assistant","createdAt":at,"id":row["id"]});
        if let Some(summary) = p["summary"].as_str() {
            msg["content"] = json!(summary)
        } else if p["kind"] == "delivery" {
            msg["kind"] = json!("system_card");
            msg["cards"] = json!([{"kind":"matter_delivery","matterId":p["matterId"],"activityId":p["activityId"]}]);
        } else {
            return None;
        }
        Some(msg)
    });
    Some((l, preview))
}
