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
fn loc(zh: impl Into<String>, en: impl Into<String>) -> LocalizedText {
    LocalizedText {
        zh: zh.into(),
        en: en.into(),
    }
}
fn available_action(
    action_id: impl Into<String>,
    kind: PresentationActionKind,
    zh: &str,
    en: &str,
    enabled: bool,
    blocked_reason: Option<LocalizedText>,
    priority: u32,
) -> AvailableAction {
    AvailableAction {
        action_id: action_id.into(),
        kind,
        label: loc(zh, en),
        enabled,
        blocked_reason,
        priority,
    }
}

#[derive(Debug, Clone, Default)]
pub struct ExtractedVerificationEvidence {
    pub evidence_facts: Option<ExecutionEvidenceFact>,
    pub worktree_facts: Option<WorktreeFacts>,
    pub attention_flags: Vec<AttentionFlag>,
    pub failure_detail: Option<String>,
    pub failure_reason_code: Option<String>,
}

pub fn extract_verification_evidence(
    r: Option<&db::ResultRecord>,
) -> ExtractedVerificationEvidence {
    let Some(x) = r else {
        return ExtractedVerificationEvidence::default();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&x.verification_json) else {
        return ExtractedVerificationEvidence::default();
    };
    let evidence_facts = value
        .get("evidenceFacts")
        .and_then(|v| serde_json::from_value::<ExecutionEvidenceFact>(v.clone()).ok());
    let worktree_facts = value
        .get("worktreeFacts")
        .and_then(|v| serde_json::from_value::<WorktreeFacts>(v.clone()).ok());
    let attention_flags = value
        .get("attentionFlags")
        .and_then(|v| serde_json::from_value::<Vec<AttentionFlag>>(v.clone()).ok())
        .unwrap_or_default();
    let failure_detail = value
        .pointer("/semantic_verification/sanitized_detail")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            value
                .pointer("/semantic_verification/summary")
                .and_then(serde_json::Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('/') && !s.contains('\\'))
        .map(|s| s.chars().take(160).collect());
    let failure_reason_code = value
        .get("failureReasonCode")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    ExtractedVerificationEvidence {
        evidence_facts,
        worktree_facts,
        attention_flags,
        failure_detail,
        failure_reason_code,
    }
}

fn parse_contract_binding(run: Option<&db::RunRecord>) -> (bool, bool) {
    let Some(run) = run else {
        return (false, false);
    };
    let parsed = serde_json::from_str::<serde_json::Value>(&run.contract_json).ok();
    let obj = parsed.as_ref().and_then(serde_json::Value::as_object);
    let legacy_compat = obj.is_none_or(|o| o.is_empty() || o.get("schemaVersion").is_none());
    let is_git_worktree = match obj
        .and_then(|o| o.get("workspaceBinding"))
        .and_then(serde_json::Value::as_str)
    {
        Some("git_worktree" | "worktree") => true,
        Some("in_place" | "shared_workspace" | "none") => false,
        _ => run.isolation == "worktree",
    };
    (is_git_worktree, legacy_compat)
}

fn is_restricted_local_code(code: &str) -> bool {
    let lower = code.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "write_not_authorized"
            | "restricted_local"
            | "restricted_local_read_only"
            | "read_only_policy_denied"
            | "admission_denied"
            | "local_access_restricted"
            | "workspace_write_denied"
            | "policy_denied"
            | "permission_denied"
    )
}

fn sanitized_failure_detail(input: &MatterPresentationInput) -> Option<LocalizedText> {
    if let Some(code) = input.failure_code.as_deref().map(str::trim) {
        let lower = code.to_ascii_lowercase();
        if lower == "worker_exit_unconfirmed"
            && input.is_read_only
            && input.execution_outcome == Some(ProjectionOutcome::Interrupted)
            && input.matter_status != "cancelled"
        {
            return Some(loc(
                "未能确认本次只读执行的结果。请先查看子线程和过程记录。",
                "The outcome of this read-only run is unconfirmed. Review the thread and its steps first.",
            ));
        }
        if lower == "worker_report_unconfirmed" {
            return Some(loc(
                "只读执行已结束，未能确认报告。请查看子线程和过程记录，任务没有重跑。",
                "Read-only execution ended without a confirmed report. Review the thread and its steps. The task was not rerun.",
            ));
        }
        if lower.contains("429") || lower.contains("rate_limit") {
            return Some(loc(
                "模型服务触发限流（HTTP 429），未产生有效交付",
                "Model service rate limited (HTTP 429); no valid delivery",
            ));
        }
        if lower.contains("quota") || lower.contains("billing") {
            return Some(loc(
                "模型服务配额不足，未产生有效交付",
                "Model service quota exhausted; no valid delivery",
            ));
        }
        if lower.contains("auth") || lower.contains("api_key") || lower.contains("401") {
            return Some(loc(
                "模型服务鉴权失败，未产生有效交付",
                "Model service authentication failed; no valid delivery",
            ));
        }
        if lower.contains("timeout") {
            return Some(loc(
                "任务执行超时，未产生有效交付",
                "Task execution timed out; no valid delivery",
            ));
        }
        if lower == "error_stub_rejected" || lower == "delivery_error_suspected" {
            return Some(loc(
                "模型返回错误响应，未产生有效交付",
                "Model returned an error response; no valid delivery",
            ));
        }
        if lower == "invalid_report" {
            return Some(loc(
                "任务报告为空或未完整保存，未产生有效交付",
                "Task report missing or empty; no valid delivery",
            ));
        }
        if lower == "engine_interrupted" {
            return Some(loc(
                "执行引擎中途中断，未产生完整交付",
                "Execution engine stopped mid-turn; no complete delivery",
            ));
        }
        if lower == "host_shutdown" {
            return Some(loc(
                "本地服务重启中断了本轮执行",
                "Interrupted by a local service restart",
            ));
        }
        if lower == "host_lease_takeover" {
            return Some(loc(
                "工作区租约切换中断了本轮执行",
                "Interrupted by a workspace lease switch",
            ));
        }
        if lower == "host_handoff_replaced" {
            return Some(loc(
                "旧执行已被新的接力任务替代",
                "Replaced by a newer handoff run",
            ));
        }
        if lower == "lease_lost" {
            return Some(loc(
                "执行租约已失效，本轮已安全停止",
                "Execution lease expired; stopped safely",
            ));
        }
        if lower == "authority_changed" || lower == "runtime_authority_changed" {
            return Some(loc(
                "运行授权已变更，本轮已安全停止",
                "Runtime authorization changed; stopped safely",
            ));
        }
        if lower == "task_access_redispatch_required" {
            return Some(loc(
                "旧任务缺少派发时的授权记录，已保留原记录。请重新派发。",
                "This older task has no dispatch authorization. Its history was kept. Dispatch a new task.",
            ));
        }
        if lower == "policy_revoked" {
            return Some(loc(
                "授权已撤销或主体已变更，本轮已停止",
                "Authorization revoked or owner changed. The run stopped.",
            ));
        }
        if lower == "authority_check_unavailable" {
            return Some(loc(
                "运行授权暂时无法验证，本轮已安全停止",
                "Runtime authorization could not be verified; stopped safely",
            ));
        }
        if lower == "watcher_lost" {
            return Some(loc(
                "授权监听中断，本轮已安全停止",
                "Authorization watcher disconnected; stopped safely",
            ));
        }
        if lower == "engine_interrupted" {
            return Some(loc(
                "执行引擎中途中断，本轮已安全停止",
                "Execution engine interrupted mid-turn",
            ));
        }
        if lower == "approval_interleaved" || lower == "runtime_approval_interleaved" {
            return Some(loc(
                "审批请求并发超出上限，本轮已安全中断",
                "Too many concurrent approval requests; stopped safely",
            ));
        }
        if lower == "approval_expired" || lower == "runtime_approval_expired" {
            return Some(loc(
                "审批等待超时，本轮已安全中断",
                "Approval timed out; stopped safely",
            ));
        }
        if lower == "user_cancelled" {
            return Some(loc("已按你的要求取消", "Cancelled at your request"));
        }
    }
    if let Some(summary) =
        input.failure_summary.as_deref().map(str::trim).filter(|s| {
            !s.is_empty() && !s.contains('/') && !s.contains('\\') && !s.contains(".json")
        })
    {
        return Some(loc(summary, summary));
    }
    None
}

#[derive(Debug, Clone)]
pub struct MatterPresentationInput {
    pub matter_id: String,
    pub number: u64,
    pub matter_status: String,
    pub run_state: Option<String>,
    pub run_host_status: Option<String>,
    pub current_follow_up: bool,
    pub run_id: Option<String>,
    pub result_id: Option<String>,
    pub is_git_worktree: bool,
    pub is_read_only: bool,
    pub legacy_compat: bool,
    pub has_open_gate: bool,
    pub open_gate_id: Option<String>,
    pub awaiting_approval: bool,
    pub waiting_question: bool,
    pub gate_continuation_state: Option<String>,
    pub resuming_after_decision: bool,
    pub restricted_local_denied: bool,
    pub execution_outcome: Option<ProjectionOutcome>,
    pub verification_status: ProjectionStatus,
    pub delivery_validity: ProjectionValidity,
    pub l1_gate: GateState,
    pub l2_review: Option<ReviewState>,
    pub reason_codes: Vec<String>,
    pub finalization_status: FinalizationState,
    pub timeline_status: TimelineState,
    pub mailbox_unknown: bool,
    pub needs_user_action_kind: Option<String>,
    pub evidence_facts: Option<ExecutionEvidenceFact>,
    pub worktree_facts: Option<WorktreeFacts>,
    pub attention_flags: Vec<AttentionFlag>,
    pub failure_code: Option<String>,
    pub failure_summary: Option<String>,
    pub started_at_ms: Option<i64>,
    pub ended_at_ms: Option<i64>,
    pub explicit_duration_ms: Option<u64>,
}

impl Default for MatterPresentationInput {
    fn default() -> Self {
        Self {
            matter_id: String::new(),
            number: 0,
            matter_status: "in_progress".into(),
            run_state: None,
            run_host_status: None,
            current_follow_up: false,
            run_id: None,
            result_id: None,
            is_git_worktree: false,
            is_read_only: false,
            legacy_compat: false,
            has_open_gate: false,
            open_gate_id: None,
            awaiting_approval: false,
            waiting_question: false,
            gate_continuation_state: None,
            resuming_after_decision: false,
            restricted_local_denied: false,
            execution_outcome: None,
            verification_status: ProjectionStatus::Pending,
            delivery_validity: ProjectionValidity::Missing,
            l1_gate: GateState::Pending,
            l2_review: None,
            reason_codes: vec![],
            finalization_status: FinalizationState::Pending,
            timeline_status: TimelineState::None,
            mailbox_unknown: false,
            needs_user_action_kind: None,
            evidence_facts: None,
            worktree_facts: None,
            attention_flags: vec![],
            failure_code: None,
            failure_summary: None,
            started_at_ms: None,
            ended_at_ms: None,
            explicit_duration_ms: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MatterPresentationBundle {
    pub presentation: MatterPresentationV1,
    pub is_git_worktree: bool,
    pub is_read_only: bool,
    pub legacy_compat: bool,
    pub evidence_facts: Option<ExecutionEvidenceFact>,
    pub worktree_facts: Option<WorktreeFacts>,
}

fn push_unique_flag(flags: &mut Vec<AttentionFlag>, flag: AttentionFlag) {
    if !flags.contains(&flag) {
        flags.push(flag);
    }
}

/// Single authoritative presentation derivation across all 12 product surfaces (ADR 164 §5.2).
pub fn build_matter_presentation(input: &MatterPresentationInput) -> MatterPresentationV1 {
    let mut view = present_matter_stage(input);
    // A completed report may still request a decision. Preserve the stage's
    // actions, duration and evidence instead of turning every warning into work.
    if view.phase == MatterPresentationPhase::Done
        && input.finalization_status != FinalizationState::Superseded
        && input.run_state.as_deref() != Some("superseded")
        && let Some(kind) = input.needs_user_action_kind.as_deref()
    {
        view.phase = MatterPresentationPhase::NeedsUser;
        view.tone = MatterPresentationTone::Warn;
        view.badge_label = if kind == "candidate_review" {
            loc("待审阅候选", "Review needed")
        } else {
            loc("等待处理", "Action needed")
        };
    }
    view
}

fn present_matter_stage(input: &MatterPresentationInput) -> MatterPresentationV1 {
    use AttentionFlag as AF;
    use FinalizationState as F;
    use MatterPresentationPhase as Phase;
    use MatterPresentationTone as Tone;
    use PresentationActionKind as Kind;
    use ProjectionOutcome as O;
    use ProjectionStatus as V;
    use TimelineState as T;

    let mut flags = Vec::new();
    for flag in &input.attention_flags {
        push_unique_flag(&mut flags, *flag);
    }
    if input.worktree_facts.as_ref().is_some_and(|wf| {
        wf.dirty_count > 0 || wf.untracked_count > 0 || wf.unfinished_git_op.is_some()
    }) || ((input.verification_status == V::Blocked || input.l1_gate == GateState::Blocked)
        && input.reason_codes.iter().any(|c| c == "dirty_worktree"))
    {
        push_unique_flag(&mut flags, AF::UncommittedWorktreeChanges);
    }
    if input
        .evidence_facts
        .as_ref()
        .is_some_and(|ev| ev.denied_tool_count > 0)
    {
        push_unique_flag(&mut flags, AF::PartialExecutionWithDenials);
    }
    if input
        .evidence_facts
        .as_ref()
        .is_some_and(|ev| ev.overflow_artifact_ref.is_some())
    {
        push_unique_flag(&mut flags, AF::ReportTruncated);
    }

    let duration_ms = input.explicit_duration_ms.filter(|&ms| ms > 0).or_else(|| {
        match (input.started_at_ms, input.ended_at_ms) {
            (Some(s), Some(e)) if s > 0 && e > s => Some((e - s) as u64),
            _ => None,
        }
    });

    let id = &input.matter_id;
    let res_or_id = input.result_id.as_deref().unwrap_or(id.as_str());
    let open_detail = || {
        available_action(
            format!("open_detail-{id}"),
            Kind::OpenDetail,
            "查看详情",
            "Details",
            true,
            None,
            50,
        )
    };
    let rerun_matter = || {
        available_action(
            format!("rerun_matter-{id}"),
            Kind::RerunMatter,
            "重新执行",
            "Rerun",
            true,
            None,
            30,
        )
    };
    let close_matter = || {
        available_action(
            format!("close_matter-{id}"),
            Kind::CloseMatter,
            "关闭",
            "Close",
            true,
            None,
            60,
        )
    };
    let reconcile_and_close_matter = || {
        available_action(
            format!("close_matter-{id}"),
            Kind::CloseMatter,
            "核对并关闭",
            "Reconcile & close",
            true,
            None,
            15,
        )
    };
    let mark_handled_matter = || {
        available_action(
            format!("close_matter-{id}"),
            Kind::CloseMatter,
            "标记已处理",
            "Mark closed",
            true,
            None,
            15,
        )
    };
    let open_permissions = || {
        available_action(
            format!("open_permissions-{id}"),
            Kind::OpenPermissions,
            "调整权限设置",
            "Open permissions",
            true,
            None,
            10,
        )
    };
    let answer_gate = || {
        let aid = input
            .open_gate_id
            .as_deref()
            .map(|g| format!("decision_gate-{g}"))
            .unwrap_or_else(|| format!("answer_gate-{id}"));
        available_action(aid, Kind::AnswerGate, "立即处理", "Respond", true, None, 1)
    };
    let reconcile_unknown = || {
        available_action(
            format!("reconcile-{res_or_id}"),
            Kind::ReconcileUnknown,
            "核对执行效果",
            "Reconcile effects",
            true,
            None,
            5,
        )
    };
    let retry_finalization = || {
        available_action(
            format!("retry_finalization-{res_or_id}"),
            Kind::RetryFinalization,
            "重试收尾",
            "Retry finalization",
            true,
            None,
            5,
        )
    };
    let merge_worktree = |enabled: bool, blocked: Option<LocalizedText>| {
        available_action(
            format!("merge_worktree-{id}"),
            Kind::MergeWorktree,
            "合回分支",
            "Merge branch",
            enabled,
            blocked,
            15,
        )
    };

    let restricted_denied = input.restricted_local_denied
        || input
            .failure_code
            .as_deref()
            .is_some_and(is_restricted_local_code)
        || input
            .reason_codes
            .iter()
            .any(|c| is_restricted_local_code(c));

    // A successor retires this result, including its failure or interruption.
    // A current decision / continuation and an explicit cancellation take precedence.
    if (input.finalization_status == F::Superseded
        || input.run_state.as_deref() == Some("superseded"))
        && input.matter_status != "cancelled"
        && !input.has_open_gate
        && !input.resuming_after_decision
        && !matches!(
            input.gate_continuation_state.as_deref(),
            Some("pending" | "leased" | "unknown")
        )
    {
        return MatterPresentationV1 {
            phase: Phase::Done,
            tone: Tone::Neutral,
            badge_label: loc("已由后续任务接替", "Superseded"),
            detail_line: None,
            attention_flags: flags,
            duration_ms,
            actions: vec![open_detail()],
        };
    }

    // 1. EffectUnknown (crash / stop unconfirmed / mailbox unknown)
    // Terminal Matters (`cancelled`, `delivered`, `completed`, `archived`, `closed`) must never
    // stay stuck in active `待对账` or emit phantom `⚠ 1` badges solely because a detached
    // historical run preserves `effect_unknown` evidence (evidence itself is NEVER erased).
    let matter_terminal = matches!(
        input.matter_status.as_str(),
        "cancelled" | "delivered" | "completed" | "archived" | "closed"
    );
    // A delivery receipt does not resolve an explicitly uncertain current
    // result. A detached run without a result remains audit history.
    let current_uncertainty = input.execution_outcome == Some(O::Unknown)
        || input.finalization_status == F::Unknown
        || input.timeline_status == T::Unknown;
    let has_historical_unknown = current_uncertainty
        || matches!(
            input.run_state.as_deref(),
            Some("effect_unknown" | "unknown")
        )
        || input.mailbox_unknown;
    let active_unknown = has_historical_unknown
        && (!matter_terminal
            || (input.matter_status == "delivered"
                && (input.current_follow_up || current_uncertainty)));
    if active_unknown
        && !matches!(
            input.run_state.as_deref(),
            Some("effect_unknown" | "unknown")
        )
        && input.execution_outcome != Some(O::Unknown)
    {
        return MatterPresentationV1 {
            phase: Phase::NeedsUser,
            tone: Tone::Warn,
            badge_label: loc("交付待核实", "Delivery unconfirmed"),
            detail_line: Some(loc(
                "执行记录已保留，请核对结果是否送达。",
                "Execution history preserved. Check result delivery.",
            )),
            attention_flags: flags,
            duration_ms,
            actions: vec![open_detail()],
        };
    }
    if active_unknown {
        let tool_calls = input
            .evidence_facts
            .as_ref()
            .map_or(0, |ev| ev.tool_call_count);
        let detail = if input.is_git_worktree {
            if tool_calls > 0 {
                loc(
                    format!(
                        "执行中断，隔离工作区保留了未合入改动（已保留 {tool_calls} 条命令记录），请核对后交由主 Bot 继续处理。"
                    ),
                    format!(
                        "Interrupted. Unmerged changes remain in the isolated worktree ({tool_calls} commands preserved). Review and hand back to the bot."
                    ),
                )
            } else {
                loc(
                    "执行中断，隔离工作区保留了未合入改动，请核对后交由主 Bot 继续处理。",
                    "Interrupted. Unmerged changes remain in the isolated worktree. Review and hand back to the bot.",
                )
            }
        } else if input.is_read_only {
            if tool_calls > 0 {
                loc(
                    format!(
                        "只读任务执行中断，未写入工作区文件（已保留 {tool_calls} 条只读记录），核对后可交由主 Bot 继续处理。"
                    ),
                    format!(
                        "Read-only task was interrupted with no workspace writes ({tool_calls} read-only steps preserved). Review to hand back to the bot."
                    ),
                )
            } else {
                loc(
                    "只读任务执行中断，未写入工作区文件，核对后可交由主 Bot 继续处理。",
                    "Read-only task was interrupted with no workspace writes. Review to hand back to the bot.",
                )
            }
        } else if tool_calls > 0 {
            loc(
                format!("执行中途失联，已保留崩溃前 {tool_calls} 条命令记录"),
                format!("Execution lost contact; {tool_calls} pre-crash tool records preserved"),
            )
        } else {
            loc(
                "执行状态未确认，需人工核对后决定后续",
                "Execution state unconfirmed; reconcile before continuing",
            )
        };
        return MatterPresentationV1 {
            phase: Phase::EffectUnknown,
            tone: Tone::Warn,
            badge_label: loc("待对账", "Needs reconciliation"),
            detail_line: Some(detail),
            attention_flags: flags,
            duration_ms,
            actions: vec![
                reconcile_unknown(),
                reconcile_and_close_matter(),
                open_detail(),
            ],
        };
    }

    // 2. Cancelled — never shadow an open decision gate or post-decision continuation
    // when the Matter itself has not been cancelled (e.g., a prior run settled as
    // `cancelled` before tripping the autonomous chain breaker).
    let has_active_gate_or_continuation = input.matter_status != "cancelled"
        && (input.has_open_gate
            || (input.matter_status == "waiting"
                && !matches!(
                    input.run_state.as_deref(),
                    Some("running" | "reserved" | "stopping")
                )
                && (input.resuming_after_decision
                    || matches!(
                        input.gate_continuation_state.as_deref(),
                        Some("pending" | "leased" | "unknown")
                    ))));
    if input.matter_status == "cancelled"
        || (input.execution_outcome == Some(O::Cancelled) && !has_active_gate_or_continuation)
    {
        let legacy = peer_state_kernel::from_legacy_row(
            &input.matter_status,
            Some("cancelled"),
            input.failure_code.as_deref(),
            duration_ms.unwrap_or(0),
        );
        if matches!(legacy, peer_state_kernel::RunOutcome::Interrupted { .. }) {
            let v2_zh = to_matter_presentation_v2(input, "", peer_state_kernel::Locale::Zh);
            let v2_en = to_matter_presentation_v2(input, "", peer_state_kernel::Locale::En);
            return MatterPresentationV1 {
                phase: Phase::Failed,
                tone: Tone::Warn,
                badge_label: loc(v2_zh.badge, v2_en.badge),
                detail_line: sanitized_failure_detail(input).or_else(|| {
                    v2_zh
                        .detail_line
                        .zip(v2_en.detail_line)
                        .map(|(zh, en)| loc(zh, en))
                }),
                attention_flags: flags,
                duration_ms,
                actions: vec![rerun_matter(), open_detail(), close_matter()],
            };
        }
        let cancelled_detail = if has_historical_unknown {
            let tool_calls = input
                .evidence_facts
                .as_ref()
                .map_or(0, |ev| ev.tool_call_count);
            Some(if tool_calls > 0 {
                loc(
                    format!("已保留崩溃前 {tool_calls} 条历史记录"),
                    format!("{tool_calls} pre-crash records preserved"),
                )
            } else {
                loc("保留历史未确认记录", "Unconfirmed historical run preserved")
            })
        } else {
            None
        };
        return MatterPresentationV1 {
            phase: Phase::Cancelled,
            tone: Tone::Neutral,
            badge_label: loc("已取消", "Cancelled"),
            detail_line: cancelled_detail,
            attention_flags: flags,
            duration_ms,
            actions: vec![open_detail(), rerun_matter()],
        };
    }

    // 3. RestrictedLocal / permission denied
    if restricted_denied {
        return MatterPresentationV1 {
            phase: Phase::NeedsUser,
            tone: Tone::Warn,
            badge_label: loc("需要调整权限", "Permissions required"),
            detail_line: Some(loc(
                "当前为受限只读模式，无法执行清理或修改操作",
                "Restricted read-only mode prevents cleanup or write operations",
            )),
            attention_flags: flags,
            duration_ms,
            actions: vec![open_permissions(), open_detail(), close_matter()],
        };
    }

    // 3b. Open Decision Gate or post-decision continuation (applies to both active
    // and already-settled Matters, e.g. autonomous progression circuit-breaker gates).
    let active_awaiting_approval = input.execution_outcome.is_none()
        && (input.awaiting_approval
            || input.run_host_status.as_deref() == Some("awaiting_approval"));
    let active_higher_wait_priority = active_awaiting_approval
        || (input.execution_outcome.is_none()
            && (input.waiting_question
                || input.run_state.as_deref() == Some("blocked")
                || input.run_host_status.as_deref() == Some("blocked")));
    if input.matter_status != "cancelled" {
        if input.has_open_gate && !active_awaiting_approval {
            return MatterPresentationV1 {
                phase: Phase::NeedsUser,
                tone: Tone::Warn,
                badge_label: loc("需要你", "Needs you"),
                detail_line: Some(loc("等待你拍板确认", "Waiting for your decision")),
                attention_flags: flags,
                duration_ms,
                actions: vec![answer_gate(), open_detail()],
            };
        }
        if !active_higher_wait_priority
            && input.matter_status == "waiting"
            && !matches!(
                input.run_state.as_deref(),
                Some("running" | "reserved" | "stopping")
            )
        {
            if input.resuming_after_decision
                || matches!(
                    input.gate_continuation_state.as_deref(),
                    Some("pending" | "leased")
                )
            {
                return MatterPresentationV1 {
                    phase: Phase::Running,
                    tone: Tone::Active,
                    badge_label: loc("推进中", "Resuming"),
                    detail_line: Some(loc(
                        "已收到拍板回复，正在唤醒继续执行",
                        "Decision recorded; resuming execution",
                    )),
                    attention_flags: flags,
                    duration_ms,
                    actions: vec![open_detail()],
                };
            }
            if input.gate_continuation_state.as_deref() == Some("unknown") {
                return MatterPresentationV1 {
                    phase: Phase::Failed,
                    tone: Tone::Danger,
                    badge_label: loc("续跑受阻", "Resume blocked"),
                    detail_line: Some(loc(
                        "拍板后的自动续跑未能完成，请重试或核对后处理",
                        "Automatic resume after decision did not complete; retry or reconcile",
                    )),
                    attention_flags: flags,
                    duration_ms,
                    actions: vec![rerun_matter(), reconcile_and_close_matter(), open_detail()],
                };
            }
        }
    }

    // 4. Active / not yet settled (execution_outcome is None)
    if input.execution_outcome.is_none() {
        if input.matter_status == "delivered" && !input.current_follow_up {
            return MatterPresentationV1 {
                phase: Phase::Done,
                tone: Tone::Good,
                badge_label: loc("已完成", "Done"),
                detail_line: None,
                attention_flags: flags,
                duration_ms,
                actions: vec![open_detail(), rerun_matter()],
            };
        }
        if input.awaiting_approval || input.run_host_status.as_deref() == Some("awaiting_approval")
        {
            return MatterPresentationV1 {
                phase: Phase::NeedsUser,
                tone: Tone::Warn,
                badge_label: loc("需要你审批", "Approval needed"),
                detail_line: Some(loc(
                    "等待你确认工具或计划审批",
                    "Waiting for your tool or plan approval",
                )),
                attention_flags: flags,
                duration_ms,
                actions: vec![answer_gate(), open_detail()],
            };
        }
        if input.waiting_question {
            return MatterPresentationV1 {
                phase: Phase::NeedsUser,
                tone: Tone::Warn,
                badge_label: loc("需要你回答", "Answer needed"),
                detail_line: Some(loc("等待你回复任务提问", "Waiting for your answer")),
                attention_flags: flags,
                duration_ms,
                actions: vec![answer_gate(), open_detail()],
            };
        }
        if input.run_state.as_deref() == Some("blocked")
            || input.run_host_status.as_deref() == Some("blocked")
        {
            return MatterPresentationV1 {
                phase: Phase::Failed,
                tone: Tone::Danger,
                badge_label: loc("执行失败", "Failed"),
                detail_line: sanitized_failure_detail(input),
                attention_flags: flags,
                duration_ms,
                actions: vec![rerun_matter(), open_detail(), close_matter()],
            };
        }
        if input.matter_status == "waiting"
            && !matches!(
                input.run_state.as_deref(),
                Some("running" | "reserved" | "stopping")
            )
        {
            let detail = if input.legacy_compat {
                loc(
                    "迁移自旧版的遗留等待任务，可核对并关闭或重新执行",
                    "Migrated waiting task; reconcile and close or rerun",
                )
            } else {
                loc(
                    "任务处于等待状态，可核对并关闭或继续推进",
                    "Task is waiting; reconcile and close or continue",
                )
            };
            return MatterPresentationV1 {
                phase: Phase::NeedsUser,
                tone: Tone::Warn,
                badge_label: loc("等待处理", "Waiting"),
                detail_line: Some(detail),
                attention_flags: flags,
                duration_ms,
                actions: vec![reconcile_and_close_matter(), open_detail()],
            };
        }
        let active_running_run = matches!(
            input.run_state.as_deref(),
            Some("running" | "preparing" | "stopping" | "working" | "verifying" | "waiting")
        );
        if (input.matter_status == "pending" && !active_running_run)
            || matches!(input.run_state.as_deref(), Some("reserved" | "queued"))
        {
            let genuinely_queued =
                matches!(input.run_state.as_deref(), Some("reserved" | "queued"));
            let mut actions = Vec::with_capacity(2);
            if input.legacy_compat || !genuinely_queued {
                actions.push(reconcile_and_close_matter());
            }
            actions.push(open_detail());
            let (badge_label, detail_line) = if genuinely_queued {
                (loc("排队中", "Queued"), None)
            } else {
                let detail = (input.legacy_compat || input.run_state.is_some()).then(|| {
                    loc(
                        "历史未关闭任务，可核对并关闭或重新派发",
                        "Legacy unclosed task; reconcile & close or dispatch again",
                    )
                });
                (loc("未启动", "Not started"), detail)
            };
            return MatterPresentationV1 {
                phase: Phase::Queued,
                tone: Tone::Neutral,
                badge_label,
                detail_line,
                attention_flags: flags,
                // Never carry a stale historical run's duration onto a queued or unstarted task.
                duration_ms: None,
                actions,
            };
        }
        return MatterPresentationV1 {
            phase: Phase::Running,
            tone: Tone::Active,
            badge_label: loc("执行中", "Running"),
            detail_line: None,
            attention_flags: flags,
            duration_ms,
            actions: vec![open_detail()],
        };
    }

    // 5. Execution failed / interrupted
    if matches!(input.execution_outcome, Some(O::Failed | O::Interrupted)) {
        let interrupted = input.execution_outcome == Some(O::Interrupted);
        return MatterPresentationV1 {
            phase: Phase::Failed,
            tone: if interrupted {
                Tone::Warn
            } else {
                Tone::Danger
            },
            badge_label: if interrupted {
                loc("执行中断", "Interrupted")
            } else {
                loc("执行失败", "Failed")
            },
            detail_line: sanitized_failure_detail(input),
            attention_flags: flags,
            duration_ms,
            actions: vec![rerun_matter(), open_detail(), close_matter()],
        };
    }

    // 7. Timeline DeadLetter or Finalization Failed
    if input.timeline_status == T::DeadLetter {
        return MatterPresentationV1 {
            phase: Phase::Failed,
            tone: Tone::Danger,
            badge_label: loc("汇报入轴失败", "Delivery failed"),
            detail_line: Some(loc(
                "任务已完成，但汇报尚未写入主聊时间轴",
                "Run finished, but timeline delivery failed",
            )),
            attention_flags: flags,
            duration_ms,
            actions: vec![reconcile_unknown(), open_detail()],
        };
    }
    if input.finalization_status == F::Failed {
        return MatterPresentationV1 {
            phase: Phase::Failed,
            tone: Tone::Danger,
            badge_label: loc("执行失败", "Failed"),
            detail_line: Some(loc(
                "任务已执行完成，主机器人整理汇报暂不可用",
                "Run finished, but main bot finalization failed",
            )),
            attention_flags: flags,
            duration_ms,
            actions: vec![retry_finalization(), open_detail()],
        };
    }

    // 8. L3 Error stub / invalid report rejected
    let l3_error_stub = input.delivery_validity == ProjectionValidity::ErrorStubRejected
        || input.reason_codes.iter().any(|c| {
            matches!(
                c.as_str(),
                "error_stub_rejected" | "delivery_error_suspected" | "invalid_report"
            )
        });
    if l3_error_stub {
        return MatterPresentationV1 {
            phase: Phase::Failed,
            tone: Tone::Danger,
            badge_label: loc("执行失败", "Failed"),
            detail_line: sanitized_failure_detail(input).or_else(|| {
                Some(loc(
                    "模型返回异常错误响应或报告无效，未产生有效交付",
                    "Model returned an error response or invalid report; no valid delivery",
                ))
            }),
            attention_flags: flags,
            duration_ms,
            actions: vec![rerun_matter(), open_detail(), close_matter()],
        };
    }

    // 9. Genuine L2 SemanticVerification::Rejected
    if input.verification_status == V::Rejected || input.l2_review == Some(ReviewState::Rejected) {
        return MatterPresentationV1 {
            phase: Phase::Failed,
            tone: Tone::Danger,
            badge_label: loc("核对未通过", "Verification rejected"),
            detail_line: sanitized_failure_detail(input).or_else(|| {
                Some(loc(
                    "独立核验未通过",
                    "Independent verification rejected the candidate",
                ))
            }),
            attention_flags: flags,
            duration_ms,
            actions: vec![rerun_matter(), open_detail(), close_matter()],
        };
    }

    // 10. Hosted worktree dirty uncommitted changes (Wave A worktreeFacts OR legacy dirty_worktree)
    if flags.contains(&AF::UncommittedWorktreeChanges) {
        let wf = input.worktree_facts.as_ref();
        let dirty_total = wf
            .map(|w| w.dirty_count.saturating_add(w.untracked_count))
            .unwrap_or(0);
        let detail = if wf.and_then(|w| w.unfinished_git_op.as_deref()).is_some() {
            loc(
                "工作树存在未完成的 Git 操作，暂不能合回",
                "Worktree has an unfinished Git operation; cannot merge yet",
            )
        } else if dirty_total > 0 {
            loc(
                format!("工作树有 {dirty_total} 处未提交改动，暂不能合回"),
                format!("Worktree has {dirty_total} uncommitted changes; cannot merge yet"),
            )
        } else {
            loc(
                "工作树有未提交改动，暂不能合回",
                "Worktree has uncommitted changes; cannot merge yet",
            )
        };
        let actions = vec![
            available_action(
                format!("inspect_dirty_worktree-{id}"),
                Kind::InspectDirtyWorktree,
                "查看未提交差异",
                "Inspect dirty diff",
                true,
                None,
                10,
            ),
            available_action(
                format!("ask_worker_commit-{id}"),
                Kind::AskWorkerCommit,
                "让 Worker 补提交",
                "Ask worker to commit",
                true,
                None,
                11,
            ),
            available_action(
                format!("discard_worktree-{id}"),
                Kind::DiscardWorktree,
                "丢弃工作树",
                "Discard worktree",
                true,
                None,
                12,
            ),
            merge_worktree(false, Some(detail.clone())),
            open_detail(),
            close_matter(),
        ];
        return MatterPresentationV1 {
            phase: Phase::NeedsUser,
            tone: Tone::Warn,
            badge_label: loc("有未提交改动", "Uncommitted changes"),
            detail_line: Some(detail),
            attention_flags: flags,
            duration_ms,
            actions,
        };
    }

    // 11. Legacy v9/rc.54 verification_status == Blocked (gentle compatibility)
    if input.verification_status == V::Blocked {
        if input.reason_codes.iter().any(|c| c == "no_code_changes") {
            return MatterPresentationV1 {
                phase: Phase::Done,
                tone: Tone::Neutral,
                badge_label: loc("已完成 · 无新增提交", "Done · No new commits"),
                detail_line: Some(loc("工作树无新增提交", "No new commits in worktree")),
                attention_flags: flags,
                duration_ms,
                actions: vec![open_detail(), rerun_matter(), mark_handled_matter()],
            };
        }
        return MatterPresentationV1 {
            phase: Phase::Failed,
            tone: Tone::Warn,
            badge_label: loc("历史核验未通过", "Legacy verification failed"),
            detail_line: blocked_fact_copy(&input.reason_codes, false).map(|(zh, en)| loc(zh, en)),
            attention_flags: flags,
            duration_ms,
            actions: vec![mark_handled_matter(), rerun_matter(), open_detail()],
        };
    }

    if input.verification_status == V::Unknown {
        return MatterPresentationV1 {
            phase: Phase::NeedsUser,
            tone: Tone::Warn,
            badge_label: loc("核验结果待确认", "Verification unconfirmed"),
            detail_line: None,
            attention_flags: flags,
            duration_ms,
            actions: vec![open_detail()],
        };
    }

    // 12. Active settling (awaiting finalization or timeline ack)
    if input.finalization_status == F::Running
        || (input.finalization_status == F::Completed && input.timeline_status == T::Pending)
        || (input.finalization_status == F::Pending
            && matches!(
                input.verification_status,
                V::Pending | V::Passed | V::Skipped
            ))
    {
        return MatterPresentationV1 {
            phase: Phase::Settling,
            tone: Tone::Active,
            badge_label: loc("整理汇报中", "Finalizing"),
            detail_line: None,
            attention_flags: flags,
            duration_ms,
            actions: vec![open_detail()],
        };
    }

    // 13. Partial execution with denials or local failures (NO auto full rerun)
    if flags.contains(&AF::PartialExecutionWithDenials) {
        let detail = if let Some(ev) = input.evidence_facts.as_ref() {
            let executed = ev
                .tool_call_count
                .saturating_sub(ev.failed_tool_count)
                .saturating_sub(ev.denied_tool_count);
            if ev.denied_tool_count > 0 && ev.failed_tool_count > 0 {
                loc(
                    format!(
                        "已执行 {executed} 项，{} 项审批被拒，{} 项执行失败",
                        ev.denied_tool_count, ev.failed_tool_count
                    ),
                    format!(
                        "Executed {executed}, {} denied, {} failed",
                        ev.denied_tool_count, ev.failed_tool_count
                    ),
                )
            } else if ev.denied_tool_count > 0 {
                loc(
                    format!("已执行 {executed} 项，{} 项审批被拒", ev.denied_tool_count),
                    format!(
                        "Executed {executed}, {} approval denied",
                        ev.denied_tool_count
                    ),
                )
            } else {
                loc(
                    format!("已执行 {executed} 项，{} 项执行失败", ev.failed_tool_count),
                    format!("Executed {executed}, {} failed", ev.failed_tool_count),
                )
            }
        } else {
            loc(
                "部分操作已执行，另有操作被拒或失败",
                "Some operations succeeded while others were denied or failed",
            )
        };
        return MatterPresentationV1 {
            phase: Phase::Done,
            tone: Tone::Warn,
            badge_label: loc("部分已执行", "Partially executed"),
            detail_line: Some(detail),
            attention_flags: flags,
            duration_ms,
            actions: vec![open_detail(), close_matter()],
        };
    }

    // 14. Writable task with zero observed local tool execution
    if flags.contains(&AF::ZeroToolExecution) {
        return MatterPresentationV1 {
            phase: Phase::Done,
            tone: Tone::Warn,
            badge_label: loc(
                "已完成 · 未观测到工具执行",
                "Done · No tool execution observed",
            ),
            detail_line: Some(loc(
                "未观测到实际本地工具执行，谨防口头自证",
                "No actual local tool execution was observed",
            )),
            attention_flags: flags,
            duration_ms,
            actions: vec![open_detail(), rerun_matter(), close_matter()],
        };
    }

    // 15. Verification infra unavailable (non-fatal)
    if input.verification_status == V::InfraUnavailable {
        return MatterPresentationV1 {
            phase: Phase::Done,
            tone: Tone::Warn,
            badge_label: loc("已完成 · 核验暂不可用", "Done · Verifier unavailable"),
            detail_line: Some(loc(
                "核验服务暂未完成，任务结果已保留",
                "Verification service unavailable; result preserved",
            )),
            attention_flags: flags,
            duration_ms,
            actions: vec![open_detail(), rerun_matter(), close_matter()],
        };
    }

    // 16. Clean hosted git_worktree with facts
    if input.is_git_worktree
        && let Some(wf) = input.worktree_facts.as_ref()
    {
        if wf.ahead_commits > 0 {
            let detail = if wf.diff_stat.files > 0 {
                loc(
                    format!(
                        "新增 {} 个提交，改动 {} 个文件",
                        wf.ahead_commits, wf.diff_stat.files
                    ),
                    format!(
                        "{} new commits, {} files changed",
                        wf.ahead_commits, wf.diff_stat.files
                    ),
                )
            } else {
                loc(
                    format!("新增 {} 个提交", wf.ahead_commits),
                    format!("{} new commits", wf.ahead_commits),
                )
            };
            return MatterPresentationV1 {
                phase: Phase::Done,
                tone: Tone::Good,
                badge_label: loc("已完成", "Done"),
                detail_line: Some(detail),
                attention_flags: flags,
                duration_ms,
                actions: vec![merge_worktree(true, None), open_detail(), close_matter()],
            };
        }
        return MatterPresentationV1 {
            phase: Phase::Done,
            tone: Tone::Neutral,
            badge_label: loc("已汇报 · 无新增提交", "Reported · No new commits"),
            detail_line: Some(loc("工作树无新增提交", "No new commits in worktree")),
            attention_flags: flags,
            duration_ms,
            actions: vec![open_detail(), rerun_matter(), close_matter()],
        };
    }

    // 17. General in_place done (or legacy worktree done without worktreeFacts)
    let mut actions = Vec::new();
    if input.is_git_worktree && input.needs_user_action_kind.as_deref() == Some("candidate_review")
    {
        actions.push(merge_worktree(true, None));
    }
    actions.push(open_detail());
    actions.push(rerun_matter());
    actions.push(close_matter());
    let detail_line = flags.contains(&AF::ReportTruncated).then(|| {
        loc(
            "报告超限已截断并保留完整溢出附件",
            "Report truncated; full output preserved in overflow artifact",
        )
    });
    MatterPresentationV1 {
        phase: Phase::Done,
        tone: Tone::Good,
        badge_label: loc("已完成", "Done"),
        detail_line,
        attention_flags: flags,
        duration_ms,
        actions,
    }
}

fn file_stat_stamp(path: &std::path::Path) -> (bool, u64, u128) {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            (true, meta.len(), mtime)
        }
        Err(_) => (false, 0, 0),
    }
}

fn pre_crash_evidence_fallback(
    data_home: Option<&std::path::Path>,
    run: Option<&db::RunRecord>,
    execution_outcome: Option<ProjectionOutcome>,
) -> Option<ExecutionEvidenceFact> {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};

    type EvidenceStamp = ((bool, u64, u128), (bool, u64, u128), (bool, u64, u128));
    type EvidenceCache = HashMap<(PathBuf, String), (EvidenceStamp, Option<ExecutionEvidenceFact>)>;
    static CACHE: OnceLock<Mutex<EvidenceCache>> = OnceLock::new();

    let home = data_home?;
    let run = run?;
    let is_unknown = matches!(run.state.as_str(), "effect_unknown" | "unknown")
        || matches!(
            execution_outcome,
            Some(
                ProjectionOutcome::Unknown
                    | ProjectionOutcome::Interrupted
                    | ProjectionOutcome::Failed
            )
        );
    if !is_unknown || run.session_id.trim().is_empty() {
        return None;
    }
    let sid = run.session_id.trim();
    let stamp: EvidenceStamp = (
        file_stat_stamp(
            &home
                .join("conversations")
                .join("external-provenance")
                .join(format!("{sid}.jsonl")),
        ),
        file_stat_stamp(&home.join("conversations").join(format!("{sid}.jsonl"))),
        file_stat_stamp(
            &home
                .join("conversations")
                .join(format!("{sid}.execution.json")),
        ),
    );
    let key = (home.to_path_buf(), sid.to_owned());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some((cached_stamp, cached_fact)) = guard.get(&key)
        && *cached_stamp == stamp
    {
        return cached_fact.clone();
    }
    let fact = peer_store::ToolProvenance::new(home)
        .list_for_conversation(sid, None)
        .ok()
        .filter(|rows| !rows.is_empty())
        .and_then(|rows| {
            let (facts, _) = crate::supervisor::gate::collect_execution_evidence_from_rows(
                &rows, None, None, true,
            );
            (facts.tool_call_count > 0).then_some(facts)
        });
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 512 && !guard.contains_key(&key) {
            guard.clear();
        }
        guard.insert(key, (stamp, fact.clone()));
    }
    fact
}

pub fn build_matter_presentation_from_records(
    records: &db::MatterPresentationRecords,
    awaiting_approval: bool,
    failure_code: Option<&str>,
) -> Result<MatterPresentationBundle> {
    build_matter_presentation_from_records_with_home(records, None, awaiting_approval, failure_code)
}

pub fn build_matter_presentation_from_records_with_home(
    records: &db::MatterPresentationRecords,
    data_home: Option<&std::path::Path>,
    awaiting_approval: bool,
    failure_code: Option<&str>,
) -> Result<MatterPresentationBundle> {
    let m = &records.matter;
    // Legacy session hints belong to the original execution. Later turns
    // supply their own approval and error facts through the worker head.
    let failure_code = failure_code.filter(|_| !records.current_follow_up);
    let run = records.run.as_ref();
    let r = records.result.as_ref();
    let verification = verification(r)?;
    let extracted = extract_verification_evidence(r);
    let (is_git_worktree, legacy_compat) = parse_contract_binding(run);
    let execution_outcome = r.map(|res| state(&res.execution_outcome)).transpose()?;
    let evidence_facts = extracted
        .evidence_facts
        .or_else(|| pre_crash_evidence_fallback(data_home, run, execution_outcome));
    let finalization_status = state(r.map_or("pending", |res| &res.finalization_status))?;
    let timeline_status = state(r.map_or("none", |res| &res.timeline_delivery_status))?;
    let ended_at_ms = run
        .and_then(|x| x.ended_at)
        .or_else(|| r.map(|res| res.ended_at));
    let input = MatterPresentationInput {
        matter_id: m.matter_id.clone(),
        number: m.number as u64,
        matter_status: m.status.clone(),
        run_state: run.map(|x| x.state.clone()),
        run_host_status: None,
        run_id: run
            .map(|x| x.run_id.clone())
            .or_else(|| m.active_run_id.clone()),
        result_id: r.map(|x| x.result_id.clone()),
        is_git_worktree,
        is_read_only: run.is_some_and(|x| x.execution_mode == "read_only"),
        legacy_compat,
        has_open_gate: !records.open_gates.is_empty(),
        open_gate_id: records.open_gates.first().map(|g| g.gate_id.clone()),
        current_follow_up: records.current_follow_up,
        awaiting_approval: records.awaiting_approval
            || (!records.current_follow_up && awaiting_approval),
        waiting_question: records.waiting_question,
        gate_continuation_state: records.gate_continuation_state.clone(),
        resuming_after_decision: records.resuming_after_decision,
        restricted_local_denied: failure_code.is_some_and(is_restricted_local_code),
        execution_outcome,
        verification_status: verification.status,
        delivery_validity: verification.delivery_validity,
        l1_gate: verification.l1,
        l2_review: verification.l2,
        reason_codes: verification.reason_codes,
        finalization_status,
        timeline_status,
        mailbox_unknown: records.mailbox_unknown,
        needs_user_action_kind: r.and_then(|res| res.needs_user_action_kind.clone()),
        evidence_facts: evidence_facts.clone(),
        worktree_facts: extracted.worktree_facts.clone(),
        attention_flags: extracted.attention_flags,
        failure_code: failure_code
            .map(str::to_owned)
            .or(extracted.failure_reason_code),
        failure_summary: extracted.failure_detail,
        started_at_ms: run.and_then(|x| x.started_at),
        ended_at_ms,
        explicit_duration_ms: None,
    };
    let presentation = build_matter_presentation(&input);
    Ok(MatterPresentationBundle {
        presentation,
        is_git_worktree,
        is_read_only: run.is_some_and(|x| x.execution_mode == "read_only"),
        legacy_compat,
        evidence_facts,
        worktree_facts: extracted.worktree_facts,
    })
}
fn decode<T: DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_str(s).map_err(|_| Error::Incompatible)
}
fn state<T: DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_value(json!(s)).map_err(|_| Error::Incompatible)
}
fn matter_title(s: &db::BotProjectionDbSnapshot, m: &db::MatterRecord) -> Option<String> {
    if let Some(title) = s
        .views
        .iter()
        .find(|v| v.matter_id == m.matter_id)
        .map(|v| v.title.trim())
        .filter(|t| !t.is_empty())
    {
        return Some(title.to_owned());
    }
    serde_json::from_str::<serde_json::Value>(&m.brief_json)
        .ok()
        .and_then(|v| v["title"].as_str().map(str::trim).map(str::to_owned))
        .filter(|t| !t.is_empty())
}

fn format_matter_display(n: u64, title: Option<&str>, zh: &str, en: &str) -> ProjectionDisplay {
    let cleaned = title
        .map(peer_state_kernel::strip_title_status_suffix)
        .filter(|t| !t.is_empty());
    match cleaned.as_deref() {
        Some(title) => display(
            &format!("#{n} {title} · {zh}"),
            &format!("#{n} {title} · {en}"),
        ),
        None => display(&format!("#{n} {zh}"), &format!("#{n} {en}")),
    }
}

fn is_non_user_interruption_code(code: Option<&str>) -> bool {
    code.is_some_and(|c| peer_state_kernel::classify_non_user_cause(c).is_some())
}

/// Bridge from `MatterPresentationInput` into the single pure-function
/// `peer_state_kernel::MatterPresentationV2` (ADR 172 §1.2).
pub fn to_matter_presentation_v2(
    input: &MatterPresentationInput,
    title: &str,
    locale: peer_state_kernel::Locale,
) -> peer_state_kernel::MatterPresentationV2 {
    use peer_state_kernel::{
        ActiveRunState, DecisionGateState, MatterAggregate, MessageId, RunId, RunIdentity,
        RunOutcome, TurnId, from_legacy_row, project_matter_v2,
    };
    let mut agg = MatterAggregate::new(&input.matter_id, input.number, title);
    agg.matter_cancelled_by_user = input.matter_status == "cancelled";
    if input.has_open_gate && !agg.matter_cancelled_by_user {
        agg.open_gate = Some(DecisionGateState {
            gate_id: input
                .open_gate_id
                .clone()
                .unwrap_or_else(|| format!("gate-{}", input.matter_id)),
            version: 1,
            summary: String::new(),
        });
    }
    let elapsed_ms = input.explicit_duration_ms.unwrap_or(0);
    if input.execution_outcome.is_none()
        && matches!(
            input.run_state.as_deref(),
            Some("running" | "reserved" | "waiting" | "stopping")
        )
    {
        let rid = input
            .run_id
            .clone()
            .unwrap_or_else(|| format!("run-{}", input.matter_id));
        agg.active_run = Some(ActiveRunState {
            identity: RunIdentity {
                run_id: RunId(rid.clone()),
                turn_id: TurnId(rid.clone()),
                assistant_message_id: MessageId(rid),
            },
            started_at_ms: input.started_at_ms.unwrap_or(0).max(0) as u64,
            last_heartbeat_ms: input.ended_at_ms.unwrap_or(0).max(0) as u64,
            step_count: 0,
            user_cancel_requested: false,
            progress_digests: Default::default(),
        });
    } else if let Some(outcome) = input.execution_outcome {
        let outcome_str = match outcome {
            ProjectionOutcome::Completed => "completed",
            ProjectionOutcome::Failed => "failed",
            ProjectionOutcome::Cancelled => "cancelled",
            ProjectionOutcome::Interrupted => "interrupted",
            ProjectionOutcome::Unknown => "unknown",
        };
        let mapped = from_legacy_row(
            &input.matter_status,
            Some(outcome_str),
            input.failure_code.as_deref(),
            elapsed_ms,
        );
        agg.last_outcome = Some(mapped);
        if matches!(
            agg.last_outcome,
            Some(RunOutcome::Interrupted { .. } | RunOutcome::Failed { .. })
        ) {
            agg.last_elapsed_ms = Some(elapsed_ms);
        }
    }
    project_matter_v2(&agg, locale)
}

struct MatterSemanticInput<'a> {
    number: u64,
    title: Option<&'a str>,
    matter_status: &'a str,
    has_open_gate: bool,
    outcome: Option<ProjectionOutcome>,
    verification: ProjectionStatus,
    reason_codes: &'a [String],
    failure_code: Option<&'a str>,
    finalization: FinalizationState,
    timeline: TimelineState,
}

fn blocked_fact_copy(codes: &[String], delivered: bool) -> Option<(&'static str, &'static str)> {
    let code = codes.first().map(String::as_str)?;
    let (zh, en) = match code {
        "dirty_worktree" => (
            if delivered {
                "工作树有未提交改动，已汇报结果"
            } else {
                "工作树有未提交改动"
            },
            if delivered {
                "Uncommitted worktree changes, receipt delivered"
            } else {
                "Worktree has uncommitted changes"
            },
        ),
        "no_code_changes" => (
            if delivered {
                "本次未产生代码提交，已汇报结果"
            } else {
                "本次未产生代码提交"
            },
            if delivered {
                "No code commit created, receipt delivered"
            } else {
                "No code commit created"
            },
        ),
        "invalid_or_dirty_commit" => (
            if delivered {
                "提交记录异常，已汇报结果"
            } else {
                "提交记录异常或工作树未清理"
            },
            if delivered {
                "Invalid commit or dirty worktree, receipt delivered"
            } else {
                "Invalid commit or dirty worktree"
            },
        ),
        "invalid_worktree_binding" => (
            if delivered {
                "托管工作树绑定异常，已汇报结果"
            } else {
                "托管工作树绑定异常"
            },
            if delivered {
                "Managed worktree binding invalid, receipt delivered"
            } else {
                "Managed worktree binding invalid"
            },
        ),
        "invalid_report" => (
            if delivered {
                "报告未完整保存，已汇报结果"
            } else {
                "报告未完整保存"
            },
            if delivered {
                "Report missing or incomplete, receipt delivered"
            } else {
                "Report missing or incomplete"
            },
        ),
        "commit_mismatch" => (
            if delivered {
                "声明提交与工作树不一致，已汇报结果"
            } else {
                "声明提交与工作树不一致"
            },
            if delivered {
                "Declared commit mismatch, receipt delivered"
            } else {
                "Declared commit mismatch"
            },
        ),
        "host_diff_mismatch" => (
            if delivered {
                "代码差异与提交不一致，已汇报结果"
            } else {
                "代码差异与提交不一致"
            },
            if delivered {
                "Host diff mismatch, receipt delivered"
            } else {
                "Host diff mismatch"
            },
        ),
        _ => return None,
    };
    Some((zh, en))
}

fn semantic_for_matter(input: MatterSemanticInput<'_>) -> (String, ProjectionDisplay) {
    use FinalizationState as F;
    use ProjectionOutcome as O;
    use ProjectionStatus as V;
    use TimelineState as T;
    let MatterSemanticInput {
        number: n,
        title,
        matter_status,
        has_open_gate,
        outcome: o,
        verification: v,
        reason_codes,
        failure_code,
        finalization: f,
        timeline: t,
    } = input;
    let (code, zh, en) = match (o, v, f, t) {
        _ if matter_status == "cancelled" => ("cancelled", "已取消", "Cancelled"),
        _ if has_open_gate => ("needs_you", "需要拍板", "Decision required"),
        (_, _, F::Superseded, _) => ("superseded", "已由后续任务接替", "Replaced by a successor"),
        (None, ..) => match matter_status {
            "delivered" => ("delivered", "已交付", "Delivered"),
            "waiting" => ("waiting", "等待中", "Waiting"),
            "pending" => ("pending", "待处理", "Pending"),
            _ => ("in_progress", "任务进行中", "Task in progress"),
        },
        (Some(O::Unknown), ..) if matter_status != "cancelled" => {
            ("reconcile", "执行结果待对账", "Reconciliation required")
        }
        (_, _, F::Unknown, _) | (_, _, _, T::Unknown) => {
            ("reconcile", "执行结果待对账", "Reconciliation required")
        }
        (_, _, _, T::DeadLetter) => ("delivery_failed", "回执入轴失败", "Receipt delivery failed"),
        (Some(O::Failed), ..) => ("run_failed", "执行失败", "Run failed"),
        (Some(O::Cancelled), ..) if is_non_user_interruption_code(failure_code) => {
            ("interrupted", "执行中断", "Run interrupted")
        }
        (Some(O::Cancelled), ..) => ("cancelled", "已取消", "Cancelled"),
        (Some(O::Interrupted), ..) => ("interrupted", "执行中断", "Run interrupted"),
        (_, _, F::Failed, _) => (
            "finalization_failed",
            "已执行完成，主机器人收尾暂不可用",
            "Run finished, finalization unavailable",
        ),
        (_, V::Blocked, F::Completed, T::Acked) => {
            let (zh, en) = blocked_fact_copy(reason_codes, true).unwrap_or((
                "核对未通过，已汇报结果",
                "Verification failed, receipt delivered",
            ));
            ("verification_failed_delivered", zh, en)
        }
        (_, V::Rejected, F::Completed, T::Acked) => (
            "verification_failed_delivered",
            "核对未通过，已汇报结果",
            "Verification failed, receipt delivered",
        ),
        (_, V::Blocked, _, _) => {
            let (zh, en) = blocked_fact_copy(reason_codes, false)
                .unwrap_or(("执行结束，核对未通过", "Run finished, verification blocked"));
            ("verification_blocked", zh, en)
        }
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
    (code.into(), format_matter_display(n, title, zh, en))
}

pub fn semantic(
    n: u64,
    o: Option<ProjectionOutcome>,
    v: ProjectionStatus,
    f: FinalizationState,
    t: TimelineState,
) -> (String, ProjectionDisplay) {
    semantic_for_matter(MatterSemanticInput {
        number: n,
        title: None,
        matter_status: "in_progress",
        has_open_gate: false,
        outcome: o,
        verification: v,
        reason_codes: &[],
        failure_code: None,
        finalization: f,
        timeline: t,
    })
}
pub(super) fn action(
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
        if let Some(gate) = fields.get("deterministic_gate").and_then(|v| v.as_object()) {
            let gate_state = gate.get("state").and_then(|v| v.as_str());
            let l1 = match gate_state {
                Some("passed") => GateState::Passed,
                Some("blocked") => GateState::Blocked,
                _ => GateState::Pending,
            };
            let reason_codes = gate
                .get("codes")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let delivery_validity = fields
                .get("delivery_validity")
                .and_then(|v| v.as_str())
                .and_then(|s| state::<ProjectionValidity>(s).ok())
                .unwrap_or(match status {
                    Status::Blocked => ProjectionValidity::Incomplete,
                    Status::Pending | Status::Unknown => ProjectionValidity::Missing,
                    _ => ProjectionValidity::Valid,
                });
            let l2 = if l1 == GateState::Blocked {
                None
            } else if let Some(semantic_state) = fields
                .get("semantic_verification")
                .and_then(|v| v.get("state"))
                .and_then(serde_json::Value::as_str)
                .and_then(|s| state::<ReviewState>(s).ok())
            {
                Some(semantic_state)
            } else {
                match status {
                    Status::Passed => Some(ReviewState::Passed),
                    Status::Rejected => Some(ReviewState::Rejected),
                    Status::InfraUnavailable => Some(ReviewState::InfraUnavailable),
                    Status::Skipped => Some(ReviewState::Skipped),
                    Status::Blocked | Status::Pending | Status::Unknown => None,
                }
            };
            return Ok(ProjectionVerification {
                status,
                delivery_validity,
                l1,
                l2,
                reason_codes,
            });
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
    duration_ms: Option<u64>,
) -> Result<FailureV1> {
    // Projection reads must not mint a new diagnostic ID on every refresh.
    let id = digest(json!([subject, stage, cause]).to_string());
    let zh = safe != Some(user_safe_message(stage, cause, false));
    let mut payload = json!({
        "subject":subject,"failureStage":stage,"causeCode":cause,
        "helperLookupSource":HelperLookupSource::None,"helperExists":null,"helperExitKind":null,
        "retryable":retryable,"diagnosticId":id,
        "userSafeMessage":user_safe_message(stage,cause,zh)
    });
    if let Some(ms) = duration_ms.filter(|ms| *ms > 0) {
        payload["durationMs"] = json!(ms);
    }
    serde_json::from_value(payload).map_err(|_| Error::Incompatible)
}

fn attempt_failure(
    a: &db::AttemptRecord,
    rejection: Option<db::ConfirmedRejection>,
) -> Result<FailureV1> {
    let real_duration = (!a.input_ref.starts_with("archive:") && a.updated_at > a.created_at)
        .then_some((a.updated_at - a.created_at) as u64);
    let failure = failure(a.diagnostic_json.as_deref(), || {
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
            real_duration,
        )
    })?;
    let fields = failure.fields();
    if !matches!(&fields.subject, FailureSubjectV1::Attempt {attempt_id} if attempt_id == &a.attempt_id)
    {
        return Ok(failure);
    }
    let cause = match (rejection, fields.failure_stage, fields.cause_code) {
        (
            Some(db::ConfirmedRejection::ReasoningEffort),
            FailureStage::ModelLoad,
            CauseCode::Unknown,
        ) => CauseCode::ModelMismatch,
        (
            Some(db::ConfirmedRejection::AcpCommand | db::ConfirmedRejection::AcpTool),
            FailureStage::AcpTurn,
            CauseCode::EngineError,
        ) if fields.stop_confirmed == Some(true) => CauseCode::AdmissionDenied,
        _ => return Ok(failure),
    };
    // A read-time explanation never mutates audit records or diagnostic identity.
    let mut fields = fields.clone();
    let zh = fields.user_safe_message
        == user_safe_message(fields.failure_stage, fields.cause_code, true);
    fields.cause_code = cause;
    fields.user_safe_message =
        user_safe_message(fields.failure_stage, fields.cause_code, zh).into();
    fields.retryable = false;
    fields.try_into().map_err(|_| Error::Incompatible)
}
fn item(
    s: &db::BotProjectionDbSnapshot,
    m: &db::MatterRecord,
    data_home: Option<&std::path::Path>,
    actions: &mut Vec<NeedsYouActionProjection>,
) -> Result<MatterProjectionV2> {
    let run = m.presentation_run(&s.runs);
    let turn = run.and_then(|r| s.worker_turns.get(&r.run_id));
    let run = turn.map(|t| &t.run).or(run);
    let r = if let Some(turn) = turn {
        turn.result.as_ref()
    } else {
        s.results.iter().find(|r| {
            r.matter_id == m.matter_id
                && run
                    .map(|ar| ar.run_id == r.run_id)
                    .unwrap_or_else(|| m.active_run_id.as_ref().is_none_or(|id| id == &r.run_id))
        })
    };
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
    let title = matter_title(s, m);
    let open_gates: Vec<&db::GateRecord> = s
        .gates
        .iter()
        .filter(|g| g.matter_id == m.matter_id && g.status == "open")
        .collect();
    let has_open_gate = !open_gates.is_empty();
    let mailbox_unknown = r.is_some_and(|x| {
        s.mailbox
            .iter()
            .any(|b| b.run_id == x.run_id && b.epoch == x.epoch && b.state == "unknown")
    });
    let waiting_question = turn.is_some_and(|t| t.waiting_question)
        || run.is_some_and(|x| {
            s.mailbox.iter().any(|b| {
                b.run_id == x.run_id
                    && b.epoch == x.epoch
                    && b.kind == "question"
                    && matches!(b.state.as_str(), "pending" | "leased")
            })
        });
    let gate_continuation_state = s
        .gate_continuations
        .iter()
        .find(|c| c.matter_id == m.matter_id)
        .map(|c| c.state.clone());
    let waiting_has_answer = m
        .waiting_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .is_some_and(|w| !w["answerSeq"].is_null());
    let pending_worker_answer = run.is_some_and(|x| {
        s.mailbox.iter().any(|b| {
            b.run_id == x.run_id && b.epoch == x.epoch && b.kind == "answer" && b.state == "pending"
        })
    });
    let active_gate_wake = s.gates.iter().any(|g| {
        g.matter_id == m.matter_id
            && g.status == "answered"
            && s.attempts.iter().any(|a| {
                matches!(a.state.as_str(), "queued" | "preparing" | "running")
                    && a.input_id == super::input::gate_resume_input_id(&g.gate_id, g.version)
            })
    });
    let resuming_after_decision = matches!(
        gate_continuation_state.as_deref(),
        Some("pending" | "leased")
    ) || waiting_has_answer
        || pending_worker_answer
        || active_gate_wake;
    let extracted = extract_verification_evidence(r);
    let evidence_facts = extracted
        .evidence_facts
        .or_else(|| pre_crash_evidence_fallback(data_home, run, execution_outcome));
    let (is_git_worktree, legacy_compat) = parse_contract_binding(run);
    let ended_at_ms = run
        .and_then(|x| x.ended_at)
        .or_else(|| r.map(|res| res.ended_at));
    let presentation = build_matter_presentation(&MatterPresentationInput {
        matter_id: m.matter_id.clone(),
        number: m.number as u64,
        matter_status: m.status.clone(),
        run_state: run.map(|x| x.state.clone()),
        run_host_status: None,
        run_id: run
            .map(|x| x.run_id.clone())
            .or_else(|| m.active_run_id.clone()),
        result_id: r.map(|x| x.result_id.clone()),
        is_git_worktree,
        is_read_only: run.is_some_and(|x| x.execution_mode == "read_only"),
        legacy_compat,
        has_open_gate,
        open_gate_id: open_gates.first().map(|g| g.gate_id.clone()),
        current_follow_up: turn.is_some(),
        awaiting_approval: turn.is_some_and(|t| t.awaiting_approval),
        waiting_question,
        gate_continuation_state,
        resuming_after_decision,
        restricted_local_denied: false,
        execution_outcome,
        verification_status: verification.status,
        delivery_validity: verification.delivery_validity,
        l1_gate: verification.l1,
        l2_review: verification.l2,
        reason_codes: verification.reason_codes.clone(),
        finalization_status: finalization.status,
        timeline_status: timeline.status,
        mailbox_unknown,
        needs_user_action_kind: r.and_then(|x| x.needs_user_action_kind.clone()),
        evidence_facts,
        worktree_facts: extracted.worktree_facts,
        attention_flags: extracted.attention_flags,
        failure_code: extracted.failure_reason_code.clone(),
        failure_summary: extracted.failure_detail,
        started_at_ms: run.and_then(|x| x.started_at),
        ended_at_ms,
        explicit_duration_ms: None,
    });
    let failure_reason_for_semantic = extracted.failure_reason_code;
    let (semantic_code, display) = semantic_for_matter(MatterSemanticInput {
        number: m.number as u64,
        title: title.as_deref(),
        matter_status: &m.status,
        has_open_gate,
        outcome: execution_outcome,
        verification: verification.status,
        reason_codes: &verification.reason_codes,
        failure_code: failure_reason_for_semantic.as_deref(),
        finalization: finalization.status,
        timeline: timeline.status,
    });
    let start = actions.len();
    for g in open_gates {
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
    if r.is_none()
        && m.status == "in_progress"
        && run.is_some_and(|r| {
            r.state == "effect_unknown" && Some(&r.run_id) == m.active_run_id.as_ref()
        })
    {
        actions.push(action(
            ActionSubject::Matter {
                matter_id: m.matter_id.clone(),
            },
            &m.matter_id,
            m.revision,
            "reconcile",
            1,
            "核对执行效果",
            "Reconcile effects",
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
            || mailbox_unknown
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
        presentation,
    })
}
pub fn read(
    k: &db::MatterKernelV10,
    main: Main<'_>,
    q: &ReadProjectionV1Request,
    feeds: Vec<Feed<'_>>,
) -> Result<ReadProjectionV1Response> {
    read_with_window(k, main, q, feeds, MatterWindow::Paged)
}

/// Ordered journals need all current Matters plus the store's bounded history
/// preview, independently of the chat limit. Plain reads retain cursor paging.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MatterWindow {
    Paged,
    WorkPanel,
}

pub fn read_with_window(
    k: &db::MatterKernelV10,
    main: Main<'_>,
    q: &ReadProjectionV1Request,
    feeds: Vec<Feed<'_>>,
    window: MatterWindow,
) -> Result<ReadProjectionV1Response> {
    read_scoped(k, main, q, feeds, window, None)
}

/// A desktop retry must recheck the selected failure, even if newer turns
/// have moved it off the first page. Never widen the public page limit.
pub(super) fn read_scoped(
    k: &db::MatterKernelV10,
    main: Main<'_>,
    q: &ReadProjectionV1Request,
    feeds: Vec<Feed<'_>>,
    window: MatterWindow,
    target: Option<&str>,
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
        .read_bot_projection_snapshot_with_options(
            main.workspace,
            main.bot,
            main.logical,
            q.after_seq
                .map(i64::try_from)
                .transpose()
                .map_err(|_| Error::Incompatible)?,
            db::ProjectionSnapshotOptions::for_read_projection_v1(),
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
        a.blocked_reason = Some("legacy_unknown".into());
        actions.push(a)
    }
    let mut items = vec![];
    for m in &s.matters {
        let x = item(&s, m, k.data_home(), &mut actions)?;
        // ADR 164 §3.6 / §5.4: Once a Matter is acked into the natural main-chat timeline,
        // never push it into snapshot.rail (eliminates permanent bottom `> 已汇报的事件 (N)`).
        if x.timeline.status != TimelineState::Acked
            && !x
                .run_id
                .as_ref()
                .is_some_and(|run| s.worker_turns.contains_key(run))
            && x.execution_outcome != Some(ProjectionOutcome::Cancelled)
            && let Some(id) = &x.result_id
        {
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
                folded_into_message_id: None,
                deep_link: m.matter_id.clone(),
                pinned: !x.action_ids.is_empty(),
            })
        }
        items.push(x)
    }
    let latest_live_attempt_at = s
        .attempts
        .iter()
        .filter(|a| !a.input_ref.starts_with("archive:"))
        .map(|a| a.created_at)
        .max();
    let mut attempts = vec![];
    let mut stopped_candidates = std::collections::HashSet::new();
    for a in &s.attempts {
        let id = &a.attempt_id;
        if target.is_some_and(|selected| selected != id) {
            continue;
        }
        // Private execution-slot phases are still one unfinished user turn in V1.
        let st = match a.state.as_str() {
            "waiting_children" | "suspended" | "parked" => AttemptState::Running,
            other => state(other)?,
        };
        // A later input must not displace an older stopped ACP failure. This
        // only selects records for verification, never grants a retry.
        let candidate = cfg!(feature = "local-daily")
            && st == AttemptState::Failed
            && a.retryable == 0
            && a.model_turn_id.is_some()
            && a.timeline_message_id.is_none()
            && a.failure_stage.as_deref() == Some("acp_turn")
            && a.failure_cause_code.as_deref() == Some("ADMISSION_DENIED");
        if st == AttemptState::Failed
            && a.retryable == 0
            && (a.input_ref.starts_with("archive:")
                || a.superseded_by_attempt_id.is_some()
                || (!candidate
                    && latest_live_attempt_at.is_some_and(|latest| a.created_at < latest)))
        {
            continue;
        }
        if candidate {
            stopped_candidates.insert(id.as_str());
        }
        let rejection = s.confirmed_rejections.get(id).copied();
        let retryable = a.retryable != 0 && rejection.is_none();
        let mut ids = vec![];
        let replacement = a
            .superseded_by_attempt_id
            .as_ref()
            .and_then(|id| s.attempts.iter().find(|x| x.attempt_id == *id));
        if replacement.is_none()
            && (st == AttemptState::EffectUnknown
                || (matches!(st, AttemptState::Failed | AttemptState::Cancelled) && retryable))
        {
            let subject = ActionSubject::Attempt {
                attempt_id: id.clone(),
            };
            let act = if st != AttemptState::EffectUnknown {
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
            ids.push(act.action_id.clone());
            if st == AttemptState::EffectUnknown {
                let skip = action(
                    act.subject.clone(),
                    id,
                    a.version,
                    "confirm_skip_unknown",
                    2,
                    "确认忽略旧回合，继续后续消息",
                    "Skip this turn and continue",
                );
                ids.push(skip.action_id.clone());
                actions.push(skip);
            }
            actions.push(act)
        }
        let failure_opt = match st {
            AttemptState::Failed => Some(attempt_failure(a, rejection)?),
            AttemptState::EffectUnknown => a
                .diagnostic_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<FailureV1>(raw).ok())
                .and_then(|f| f.for_unknown(id)),
            _ => None,
        };
        let duration_ms = failure_opt
            .as_ref()
            .and_then(FailureV1::duration_ms)
            .or_else(|| {
                (!a.input_ref.starts_with("archive:") && a.updated_at > a.created_at)
                    .then_some((a.updated_at - a.created_at) as u64)
            });
        attempts.push(TurnAttemptProjection {
            created_at_ms: u64::try_from(a.created_at).ok().filter(|t| *t > 0),
            input_id: a.input_id.clone(),
            attempt_id: id.clone(),
            parent_attempt_id: a.parent_attempt_id.clone(),
            superseded_by_attempt_id: a.superseded_by_attempt_id.clone(),
            replacement_state: replacement.map(|x| match x.state.as_str() {
                "waiting_children" | "suspended" | "parked" => "running".into(),
                _ => x.state.clone(),
            }),
            state: st,
            version: a.version as u64,
            failure: failure_opt,
            duration_ms,
            retryable: st != AttemptState::EffectUnknown && retryable,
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
    // The store includes extra candidates for reconciliation, e.g. a
    // cancelled Matter with an old mailbox entry. Count by current
    // presentation, before paging, so groups are disjoint and add up.
    let open_count = items
        .iter()
        .filter(|m| m.presentation.phase.work_group() != MatterWorkGroup::Closed)
        .count();
    let archived_total = (s.active_matter_count + s.archived_total).saturating_sub(open_count);
    let next_cursor = ((window == MatterWindow::Paged && items.len() > end)
        || attempts.len() > end
        || rail.len() > end)
        .then(|| format!("{tag}:{end}"));
    Ok(ReadProjectionV1Response {
        schema_version: VersionOne,
        generation: s.generation as u64,
        snapshot_seq: s.snapshot_seq as u64,
        logical_conversation_id: main.logical.into(),
        segment_no: s.segment_no.unwrap_or_default() as u64,
        source_watermarks,
        items: match window {
            MatterWindow::Paged => page(items, offset, end),
            MatterWindow::WorkPanel => items,
        },
        // A desktop subscription must not lose the receipt on an older
        // failed input just because a different message was answered.
        // Carry the store's pending retry candidates alongside the page.
        // This adds no authority. Core still verifies each action.
        attempts: match window {
            MatterWindow::Paged => page(attempts, offset, end),
            MatterWindow::WorkPanel => attempts
                .into_iter()
                .enumerate()
                .filter_map(|(i, a)| {
                    let unresolved = a.state == AttemptState::Failed
                        && a.superseded_by_attempt_id.is_none()
                        && a.message_id.is_none()
                        && (a.retryable
                            || stopped_candidates.contains(a.attempt_id.as_str())
                            || s.confirmed_rejections.get(&a.attempt_id)
                                == Some(&db::ConfirmedRejection::AcpCommand));
                    ((offset..end).contains(&i) || unresolved).then_some(a)
                })
                .collect(),
        },
        rail: page(rail, offset, end),
        actions,
        tombstones: vec![],
        next_cursor,
        reset_required: reset,
        archived_total: Some(archived_total as u64),
        has_more_archived: Some(s.has_more_archived),
        next_archived_cursor: s.next_archived_cursor.map(|c| c.encode()),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedMatterProjectionPage {
    pub generation: u64,
    pub snapshot_seq: u64,
    pub items: Vec<MatterProjectionV2>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// Read-only deterministic cursor pagination over fully closed archived Matters,
/// projecting every item through the single authoritative `MatterPresentationV1` builder.
pub fn read_archived_matters_page(
    k: &db::MatterKernelV10,
    main: Main<'_>,
    cursor: Option<&str>,
    limit: usize,
) -> Result<ArchivedMatterProjectionPage> {
    if !(1..=100).contains(&limit) {
        return Err(Error::Incompatible);
    }
    let decoded = cursor
        .map(db::ArchivedMatterCursor::decode)
        .transpose()
        .map_err(|_| Error::Incompatible)?;
    let page = k
        .read_archived_matters_page(
            main.workspace,
            main.bot,
            main.logical,
            decoded.as_ref(),
            limit,
        )
        .map_err(|e| match e {
            db::Error::Fenced => Error::PermissionDenied,
            e => e.into(),
        })?;
    let snapshot = db::BotProjectionDbSnapshot {
        generation: page.generation,
        snapshot_seq: page.snapshot_seq,
        writer_mode: db::WorkspaceMode::Active,
        quarantine_reasons: Vec::new(),
        segment_no: None,
        reset_required: false,
        matters: page.matters,
        runs: page.runs,
        results: page.results,
        worker_turns: page.worker_turns,
        resources: page.resources,
        views: page.views,
        attempts: Vec::new(),
        confirmed_rejections: Default::default(),
        gates: page.gates,
        gate_continuations: Vec::new(),
        mailbox: page.mailbox,
        activities: Vec::new(),
        timeline: Vec::new(),
        active_matter_count: 0,
        archived_total: 0,
        has_more_archived: page.has_more,
        next_archived_cursor: page.next_cursor.clone(),
    };
    let mut actions = Vec::new();
    let mut items = Vec::with_capacity(snapshot.matters.len());
    for m in &snapshot.matters {
        items.push(item(&snapshot, m, k.data_home(), &mut actions)?);
    }
    Ok(ArchivedMatterProjectionPage {
        generation: snapshot.generation as u64,
        snapshot_seq: snapshot.snapshot_seq as u64,
        items,
        has_more: page.has_more,
        next_cursor: page.next_cursor.map(|c| c.encode()),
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
    cursor: Option<&str>,
    limit: usize,
) -> Result<db::legacy_archive::LegacyThreadPage> {
    use db::legacy_archive::*;
    if !(1..=200).contains(&limit) {
        return Err(Error::Incompatible);
    }
    let cursor = cursor
        .map(str::parse::<u64>)
        .transpose()
        .map_err(|_| Error::Incompatible)?;
    reader
        .read_legacy_matter_thread(
            &ArchiveScope {
                workspace_id: main.workspace.into(),
                bot_id: main.bot.into(),
            },
            matter,
            message,
            cursor,
            limit,
        )
        .map_err(|e| match e {
            ArchiveError::Unauthorized => Error::PermissionDenied,
            _ => Error::SourceMissing,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settled_matter_with_open_gate_and_zero_tool_execution_projects_needs_user() {
        let pres = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-breaker-3".into(),
            number: 3,
            matter_status: "waiting".into(),
            run_state: Some("settled".into()),
            has_open_gate: true,
            open_gate_id: Some("gate-breaker-3".into()),
            execution_outcome: Some(ProjectionOutcome::Completed),
            verification_status: ProjectionStatus::Passed,
            delivery_validity: ProjectionValidity::Valid,
            finalization_status: FinalizationState::Completed,
            timeline_status: TimelineState::Acked,
            attention_flags: vec![AttentionFlag::ZeroToolExecution],
            ..Default::default()
        });
        assert_eq!(pres.phase, MatterPresentationPhase::NeedsUser);
        assert_eq!(pres.tone, MatterPresentationTone::Warn);
        assert_eq!(pres.badge_label.zh, "需要你");
        assert_eq!(pres.badge_label.en, "Needs you");
        assert_eq!(
            pres.detail_line.as_ref().map(|d| d.zh.as_str()),
            Some("等待你拍板确认")
        );
        assert_eq!(pres.attention_flags, vec![AttentionFlag::ZeroToolExecution]);
        assert_eq!(pres.actions.len(), 2);
        assert_eq!(pres.actions[0].kind, PresentationActionKind::AnswerGate);
        assert_eq!(pres.actions[0].action_id, "decision_gate-gate-breaker-3");
        assert_eq!(pres.actions[1].kind, PresentationActionKind::OpenDetail);

        let (code, display) = semantic_for_matter(MatterSemanticInput {
            number: 3,
            title: Some("Idle Step 3"),
            matter_status: "waiting",
            has_open_gate: true,
            outcome: Some(ProjectionOutcome::Completed),
            verification: ProjectionStatus::Passed,
            reason_codes: &[],
            failure_code: None,
            finalization: FinalizationState::Completed,
            timeline: TimelineState::Acked,
        });
        assert_eq!(code, "needs_you");
        assert!(display.zh.contains("需要拍板"));
    }

    #[test]
    fn settled_matter_after_answering_gate_projects_resuming_and_unknown_projects_blocked() {
        let resuming = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-breaker-3".into(),
            number: 3,
            matter_status: "waiting".into(),
            run_state: Some("settled".into()),
            has_open_gate: false,
            resuming_after_decision: true,
            execution_outcome: Some(ProjectionOutcome::Completed),
            verification_status: ProjectionStatus::Passed,
            delivery_validity: ProjectionValidity::Valid,
            finalization_status: FinalizationState::Completed,
            timeline_status: TimelineState::Acked,
            attention_flags: vec![AttentionFlag::ZeroToolExecution],
            ..Default::default()
        });
        assert_eq!(resuming.phase, MatterPresentationPhase::Running);
        assert_eq!(resuming.tone, MatterPresentationTone::Active);
        assert_eq!(resuming.badge_label.zh, "推进中");
        assert_eq!(resuming.badge_label.en, "Resuming");
        assert_eq!(
            resuming.attention_flags,
            vec![AttentionFlag::ZeroToolExecution]
        );

        let blocked = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-breaker-3".into(),
            number: 3,
            matter_status: "waiting".into(),
            run_state: Some("settled".into()),
            has_open_gate: false,
            gate_continuation_state: Some("unknown".into()),
            execution_outcome: Some(ProjectionOutcome::Completed),
            verification_status: ProjectionStatus::Passed,
            delivery_validity: ProjectionValidity::Valid,
            finalization_status: FinalizationState::Completed,
            timeline_status: TimelineState::Acked,
            ..Default::default()
        });
        assert_eq!(blocked.phase, MatterPresentationPhase::Failed);
        assert_eq!(blocked.tone, MatterPresentationTone::Danger);
        assert_eq!(blocked.badge_label.zh, "续跑受阻");
        assert_eq!(blocked.badge_label.en, "Resume blocked");

        // Normal settled Matter without open gate and without waiting status is unchanged.
        let normal_done = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-normal".into(),
            number: 4,
            matter_status: "delivered".into(),
            run_state: Some("settled".into()),
            has_open_gate: false,
            execution_outcome: Some(ProjectionOutcome::Completed),
            verification_status: ProjectionStatus::Passed,
            delivery_validity: ProjectionValidity::Valid,
            finalization_status: FinalizationState::Completed,
            timeline_status: TimelineState::Acked,
            attention_flags: vec![AttentionFlag::ZeroToolExecution],
            ..Default::default()
        });
        assert_eq!(normal_done.phase, MatterPresentationPhase::Done);
        assert_eq!(normal_done.badge_label.zh, "已完成 · 未观测到工具执行");
    }

    #[test]
    fn r42_cancelled_prior_run_never_shadows_open_gate_or_post_decision_continuation() {
        // 1. waiting + O::Cancelled + open_gate -> NeedsUser (never Cancelled) with AnswerGate action.
        let open_gate = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-71".into(),
            number: 71,
            matter_status: "waiting".into(),
            run_state: Some("settled".into()),
            has_open_gate: true,
            open_gate_id: Some("gate-71".into()),
            execution_outcome: Some(ProjectionOutcome::Cancelled),
            verification_status: ProjectionStatus::Skipped,
            delivery_validity: ProjectionValidity::Valid,
            finalization_status: FinalizationState::Completed,
            timeline_status: TimelineState::Acked,
            ..Default::default()
        });
        assert_eq!(open_gate.phase, MatterPresentationPhase::NeedsUser);
        assert_eq!(open_gate.tone, MatterPresentationTone::Warn);
        assert_eq!(open_gate.badge_label.zh, "需要你");
        assert!(
            open_gate
                .actions
                .iter()
                .any(|a| a.kind == PresentationActionKind::AnswerGate)
        );

        // 2. waiting + O::Cancelled + resuming_after_decision -> Running("推进中").
        let resuming = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-71".into(),
            number: 71,
            matter_status: "waiting".into(),
            run_state: Some("settled".into()),
            has_open_gate: false,
            resuming_after_decision: true,
            execution_outcome: Some(ProjectionOutcome::Cancelled),
            verification_status: ProjectionStatus::Skipped,
            delivery_validity: ProjectionValidity::Valid,
            finalization_status: FinalizationState::Completed,
            timeline_status: TimelineState::Acked,
            ..Default::default()
        });
        assert_eq!(resuming.phase, MatterPresentationPhase::Running);
        assert_eq!(resuming.tone, MatterPresentationTone::Active);
        assert_eq!(resuming.badge_label.zh, "推进中");

        // 3. waiting + O::Cancelled + gate_continuation=unknown -> Failed("续跑受阻").
        let blocked = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-71".into(),
            number: 71,
            matter_status: "waiting".into(),
            run_state: Some("settled".into()),
            has_open_gate: false,
            gate_continuation_state: Some("unknown".into()),
            execution_outcome: Some(ProjectionOutcome::Cancelled),
            verification_status: ProjectionStatus::Skipped,
            delivery_validity: ProjectionValidity::Valid,
            finalization_status: FinalizationState::Completed,
            timeline_status: TimelineState::Acked,
            ..Default::default()
        });
        assert_eq!(blocked.phase, MatterPresentationPhase::Failed);
        assert_eq!(blocked.tone, MatterPresentationTone::Danger);
        assert_eq!(blocked.badge_label.zh, "续跑受阻");

        // 4. Truly cancelled Matter or O::Cancelled without gate/continuation stays Cancelled.
        let matter_cancelled = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-cancelled".into(),
            number: 72,
            matter_status: "cancelled".into(),
            has_open_gate: true,
            execution_outcome: Some(ProjectionOutcome::Cancelled),
            ..Default::default()
        });
        assert_eq!(matter_cancelled.phase, MatterPresentationPhase::Cancelled);

        let run_cancelled_no_gate = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-cancelled-2".into(),
            number: 74,
            matter_status: "in_progress".into(),
            run_state: Some("settled".into()),
            has_open_gate: false,
            execution_outcome: Some(ProjectionOutcome::Cancelled),
            ..Default::default()
        });
        assert_eq!(
            run_cancelled_no_gate.phase,
            MatterPresentationPhase::Cancelled
        );

        // 5. Fine-grained interruption codes render honest localized copy.
        let engine_int = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-int".into(),
            number: 75,
            matter_status: "in_progress".into(),
            run_state: Some("settled".into()),
            execution_outcome: Some(ProjectionOutcome::Interrupted),
            failure_code: Some("engine_interrupted".into()),
            ..Default::default()
        });
        assert_eq!(engine_int.phase, MatterPresentationPhase::Failed);
        assert_eq!(engine_int.tone, MatterPresentationTone::Warn);
        assert_eq!(engine_int.badge_label.zh, "执行中断");
        assert!(
            engine_int
                .detail_line
                .as_ref()
                .is_some_and(|d| d.zh.contains("执行引擎中途中断"))
        );
    }

    #[test]
    fn r43_non_user_cancelled_outcome_reclassifies_as_interrupted_while_user_stays_cancelled() {
        for code in [
            "host_shutdown",
            "host_lease_takeover",
            "host_handoff_replaced",
            "lease_lost",
            "authority_changed",
            "runtime_authority_changed",
            "policy_revoked",
            "authority_check_unavailable",
            "watcher_lost",
            "approval_interleaved",
            "approval_expired",
            "engine_interrupted",
        ] {
            let p = build_matter_presentation(&MatterPresentationInput {
                matter_id: "m-hist".into(),
                number: 72,
                matter_status: "waiting".into(),
                run_state: Some("settled".into()),
                execution_outcome: Some(ProjectionOutcome::Cancelled),
                failure_code: Some(code.into()),
                verification_status: ProjectionStatus::Skipped,
                delivery_validity: ProjectionValidity::Valid,
                finalization_status: FinalizationState::Completed,
                timeline_status: TimelineState::Acked,
                ..Default::default()
            });
            assert_eq!(p.phase, MatterPresentationPhase::Failed, "{code}");
            assert_eq!(p.badge_label.zh, "执行中断", "{code}");
            assert!(p.detail_line.is_some(), "{code}");

            let (sem_code, disp) = semantic_for_matter(MatterSemanticInput {
                number: 72,
                title: Some("Check"),
                matter_status: "waiting",
                has_open_gate: false,
                outcome: Some(ProjectionOutcome::Cancelled),
                verification: ProjectionStatus::Skipped,
                reason_codes: &[],
                failure_code: Some(code),
                finalization: FinalizationState::Completed,
                timeline: TimelineState::Acked,
            });
            assert_eq!(sem_code, "interrupted", "{code}");
            assert!(disp.zh.contains("执行中断"), "{code}: {}", disp.zh);
        }

        let user_p = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-user".into(),
            number: 60,
            matter_status: "waiting".into(),
            run_state: Some("settled".into()),
            execution_outcome: Some(ProjectionOutcome::Cancelled),
            failure_code: Some("user_cancelled".into()),
            verification_status: ProjectionStatus::Skipped,
            delivery_validity: ProjectionValidity::Valid,
            finalization_status: FinalizationState::Completed,
            timeline_status: TimelineState::Acked,
            ..Default::default()
        });
        assert_eq!(user_p.phase, MatterPresentationPhase::Cancelled);
        assert_eq!(user_p.badge_label.zh, "已取消");
    }

    #[test]
    fn r45e_readonly_effect_unknown_never_claims_unconfirmed_writes_while_worktree_preserves_changes_copy()
     {
        let ro = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-78".into(),
            number: 78,
            matter_status: "in_progress".into(),
            run_state: Some("effect_unknown".into()),
            is_git_worktree: false,
            is_read_only: true,
            ..Default::default()
        });
        let ro_detail = ro.detail_line.as_ref().expect("readonly detail line");
        assert!(ro_detail.zh.contains("只读任务"));
        assert!(ro_detail.zh.contains("未写入工作区文件"));
        assert!(!ro_detail.zh.contains("写入结果尚未确认"));
        assert!(!ro_detail.zh.contains("保留改动"));

        let wt = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-80".into(),
            number: 80,
            matter_status: "in_progress".into(),
            run_state: Some("effect_unknown".into()),
            is_git_worktree: true,
            is_read_only: false,
            ..Default::default()
        });
        let wt_detail = wt.detail_line.as_ref().expect("worktree detail line");
        assert!(wt_detail.zh.contains("隔离工作区保留了未合入改动"));
    }

    #[test]
    fn work_groups_distinguish_current_obligations_from_auditable_history() {
        use MatterWorkGroup::{Closed, NeedsYou};
        let delivered = || MatterPresentationInput {
            matter_status: "delivered".into(),
            run_state: Some("settled".into()),
            execution_outcome: Some(ProjectionOutcome::Completed),
            verification_status: ProjectionStatus::Passed,
            finalization_status: FinalizationState::Completed,
            timeline_status: TimelineState::Acked,
            ..Default::default()
        };
        let group = |input| build_matter_presentation(&input).phase.work_group();
        assert_eq!(group(delivered()), Closed);
        for input in [
            MatterPresentationInput {
                execution_outcome: Some(ProjectionOutcome::Unknown),
                ..delivered()
            },
            MatterPresentationInput {
                finalization_status: FinalizationState::Unknown,
                ..delivered()
            },
            MatterPresentationInput {
                timeline_status: TimelineState::DeadLetter,
                ..delivered()
            },
            MatterPresentationInput {
                timeline_status: TimelineState::Unknown,
                ..delivered()
            },
            MatterPresentationInput {
                verification_status: ProjectionStatus::Unknown,
                ..delivered()
            },
            MatterPresentationInput {
                needs_user_action_kind: Some("candidate_review".into()),
                ..delivered()
            },
        ] {
            assert_eq!(group(input), NeedsYou);
        }
        for input in [
            MatterPresentationInput {
                verification_status: ProjectionStatus::InfraUnavailable,
                ..delivered()
            },
            MatterPresentationInput {
                attention_flags: vec![AttentionFlag::PartialExecutionWithDenials],
                ..delivered()
            },
            MatterPresentationInput {
                execution_outcome: None,
                run_state: Some("effect_unknown".into()),
                ..delivered()
            },
            MatterPresentationInput {
                finalization_status: FinalizationState::Superseded,
                execution_outcome: Some(ProjectionOutcome::Failed),
                needs_user_action_kind: Some("candidate_review".into()),
                ..delivered()
            },
            MatterPresentationInput {
                matter_status: "cancelled".into(),
                execution_outcome: Some(ProjectionOutcome::Interrupted),
                ..delivered()
            },
        ] {
            assert_eq!(group(input), Closed);
        }
    }

    #[test]
    fn r45f_pending_matter_with_active_running_run_projects_running_not_unstarted() {
        for run_state in ["running", "preparing", "stopping", "working", "verifying"] {
            let p = build_matter_presentation(&MatterPresentationInput {
                matter_id: "m-86".into(),
                number: 86,
                matter_status: "pending".into(),
                run_state: Some(run_state.into()),
                ..Default::default()
            });
            assert_eq!(
                p.phase,
                MatterPresentationPhase::Running,
                "active run_state={run_state} must override outer pending status"
            );
            assert_eq!(p.badge_label.zh, "执行中");
        }
        // Genuine pending matter with NO active run still renders 未启动.
        let unstarted = build_matter_presentation(&MatterPresentationInput {
            matter_id: "m-87".into(),
            number: 87,
            matter_status: "pending".into(),
            run_state: None,
            ..Default::default()
        });
        assert_eq!(unstarted.phase, MatterPresentationPhase::Queued);
        assert_eq!(unstarted.badge_label.zh, "未启动");
    }
}
