//! Four-engine in-place resume, bounded `<= 8 KB` redacted context handoff,
//! atomic `settle_or_drain`, and parent-bot epoch result notifications (ADR 175 §4–§6).

use super::*;
use peer_store::matter::v10::actor_for;
use peer_store::matter::v11::{
    DeliveryEngineKind, DeliveryHeadState, DeliveryMode, DeliveryTargetKind, SettleOrContinueCmd,
    SettleOrContinueOutcome, WorkerDeliveryRow, WorkerEpochResultRow,
};
use sha2::{Digest, Sha256};

pub const MAX_CONTEXT_HANDOFF_SUMMARY_BYTES: usize = 8_192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumePlanDecision {
    NativeResume {
        native_session_id: Option<String>,
    },
    ContextHandoff {
        reason: String,
        summary_bytes: usize,
    },
}

pub(crate) fn head_state_from_plan(plan: &Value) -> DeliveryHeadState {
    if plan["delegationOrigin"]["supersededBy"].is_string() {
        return DeliveryHeadState::Superseded;
    }
    if matches!(
        plan["runner"]["blockedReason"].as_str(),
        Some("execution_outcome_unknown" | "cancelled_outcome_unknown")
    ) {
        return DeliveryHeadState::EffectUnknown;
    }
    // The session list groups interruptions under awaiting_outcome. A
    // checkpoint with an ended, interrupted run has no live turn to stop.
    let origin = &plan["delegationOrigin"];
    if origin["runtimeOutcome"] == "unknown" {
        return DeliveryHeadState::EffectUnknown;
    }
    if plan["status"] == "interrupted"
        && origin["phase"] == "interrupted"
        && plan["sessionExecution"]["endedAt"].is_string()
    {
        return DeliveryHeadState::Settled;
    }
    let status = derive_session_status(plan);
    match status.as_str() {
        "running" | "starting" | "queued" => DeliveryHeadState::Running,
        "waiting_agent" => DeliveryHeadState::WaitingQuestion,
        "stopping" | "awaiting_outcome" | "verifying" => DeliveryHeadState::Stopping,
        "result_ready" | "accepted" | "failed" | "interrupted" | "cancelled" | "paused" => {
            DeliveryHeadState::Settled
        }
        _ => DeliveryHeadState::Idle,
    }
}

/// Build a `<= 8,192 B` redacted continuity summary when native resume is
/// unavailable (expired session, fingerprint drift, or ACP without resume).
/// Never embeds raw credentials, secrets, permission grants, or hidden chain-of-thought.
pub fn build_redacted_handoff_summary(
    plan: Option<&Value>,
    followup_text: &str,
) -> (String, usize) {
    let mut parts = Vec::new();
    parts.push("[Peer In-Place Continuation Handoff]".to_owned());
    if let Some(p) = plan {
        if let Some(title) = p["title"].as_str().filter(|s| !s.trim().is_empty()) {
            parts.push(format!("Task: {}", redact_and_clip(title, 240)));
        }
        if let Some(goal) = p["goal"].as_str().filter(|s| !s.trim().is_empty()) {
            parts.push(format!("Original goal: {}", redact_and_clip(goal, 1_500)));
        }
        if let Some(last) = p["delegationOrigin"]["lastWorkerOutput"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
        {
            parts.push(format!(
                "Latest worker output excerpt:\n{}",
                redact_and_clip(last, 3_200)
            ));
        }
    }
    parts.push(format!(
        "<worker_followup>\n{}\n</worker_followup>",
        redact_and_clip(followup_text, 2_400)
    ));
    let joined = parts.join("\n\n");
    let clipped =
        crate::runner::clip_utf8_bytes(&joined, MAX_CONTEXT_HANDOFF_SUMMARY_BYTES).to_owned();
    let bytes = clipped.len();
    (clipped, bytes)
}

fn redact_and_clip(raw: &str, max_bytes: usize) -> String {
    let redacted =
        peer_store::memory_markdown::redact_credential_text(&crate::redact_shell_output(raw));
    let safe = if crate::memory_secret_reason(&redacted).is_some() {
        "[REDACTED_SENSITIVE_CONTENT]".to_owned()
    } else {
        redacted
    };
    crate::runner::clip_utf8_bytes(&safe, max_bytes).to_owned()
}

/// Wrap queued follow-up messages inside a strict factual data fence for Peer Core
/// turn-boundary consumption so follow-up text can never promote to system instructions.
pub fn format_followup_data_fence(deliveries: &[WorkerDeliveryRow]) -> String {
    let mut out = String::new();
    for item in deliveries {
        let sender = item.sender_kind.as_str();
        let body = redact_and_clip(&item.body_text, 16_000);
        out.push_str(&format!(
            "<worker_followup delivery_id=\"{}\" sender=\"{}\" seq=\"{}\">\n{}\n</worker_followup>\n",
            item.delivery_id, sender, item.seq, body
        ));
    }
    out
}

/// Decide native in-place resume vs honest `<= 8 KB` context handoff for all four engines,
/// and update the plan's follow-up epoch & prompt when waking a settled/waiting worker.
pub(crate) fn prepare_in_place_resume(
    supervisor: &SessionSupervisor,
    plan: Option<&Value>,
    workspace_id: &str,
    target_id: &str,
    new_epoch: u64,
    followup_text: &str,
    engine_kind: DeliveryEngineKind,
) -> Result<ResumePlanDecision, ProjectError> {
    let plan_ref = plan.ok_or_else(|| ProjectError::code("session_state_changed"))?;
    if !plan_ref["delegationOrigin"]["matterId"].is_null() {
        return Err(ProjectError::code("worker_delivery_unconfirmed"));
    }
    let external_session_ref = plan_ref["delegationOrigin"]["externalSessionRef"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    let acp_supports_resume = plan_ref["delegationOrigin"]["acpSupportsResume"]
        .as_bool()
        .unwrap_or(false);

    let decision = match engine_kind {
        DeliveryEngineKind::Peer => ResumePlanDecision::NativeResume {
            native_session_id: plan_ref["delegationOrigin"]["workerConversationId"]
                .as_str()
                .map(str::to_owned),
        },
        DeliveryEngineKind::Codex => {
            if let Some(ref sid) = external_session_ref {
                ResumePlanDecision::NativeResume {
                    native_session_id: Some(sid.clone()),
                }
            } else {
                let (_, bytes) = build_redacted_handoff_summary(Some(plan_ref), followup_text);
                ResumePlanDecision::ContextHandoff {
                    reason: "native_session_missing".into(),
                    summary_bytes: bytes,
                }
            }
        }
        DeliveryEngineKind::ClaudeCode => {
            if let Some(ref sid) = external_session_ref
                && uuid::Uuid::parse_str(sid).is_ok()
            {
                ResumePlanDecision::NativeResume {
                    native_session_id: Some(sid.clone()),
                }
            } else {
                let (_, bytes) = build_redacted_handoff_summary(Some(plan_ref), followup_text);
                ResumePlanDecision::ContextHandoff {
                    reason: "claude_resume_uuid_missing".into(),
                    summary_bytes: bytes,
                }
            }
        }
        DeliveryEngineKind::Acp => {
            if acp_supports_resume && external_session_ref.is_some() {
                ResumePlanDecision::NativeResume {
                    native_session_id: external_session_ref,
                }
            } else {
                let (_, bytes) = build_redacted_handoff_summary(Some(plan_ref), followup_text);
                ResumePlanDecision::ContextHandoff {
                    reason: if acp_supports_resume {
                        "acp_session_missing".into()
                    } else {
                        "driver_no_resume".into()
                    },
                    summary_bytes: bytes,
                }
            }
        }
    };

    let plan_id = plan_ref["planId"]
        .as_str()
        .ok_or_else(|| ProjectError::code("session_state_changed"))?;
    let _guard = supervisor.transition_lock()?;
    let mut latest = supervisor.read_plan(plan_id)?;
    if latest["delegationOrigin"]["executionGeneration"]
        != plan_ref["delegationOrigin"]["executionGeneration"]
        || latest["delegationOrigin"]["followUpEpoch"]
            != plan_ref["delegationOrigin"]["followUpEpoch"]
        || !latest["delegationOrigin"]["matterId"].is_null()
    {
        return Err(ProjectError::code("session_state_changed"));
    }
    let task = supervisor.next_task_access(&latest, new_epoch)?;
    latest["delegationOrigin"]["taskAccess"] = json!(task);
    latest["delegationOrigin"]["followUpEpoch"] = json!(new_epoch);
    latest["delegationOrigin"]["phase"] = json!("queued");
    latest["delegationOrigin"]["continueWorkerConversation"] = json!(true);
    latest["status"] = json!("accepted");
    latest["runner"]["status"] = json!("running");
    match &decision {
        ResumePlanDecision::NativeResume { .. } => {
            latest["delegationOrigin"]["followUpPrompt"] = json!(followup_text);
            latest["delegationOrigin"]["deliveryMode"] = json!("resumed_in_place");
        }
        ResumePlanDecision::ContextHandoff { .. } => {
            let (summary, _) = build_redacted_handoff_summary(Some(&latest), followup_text);
            latest["delegationOrigin"]["followUpPrompt"] = json!(summary);
            latest["delegationOrigin"]["deliveryMode"] = json!("continued_with_context_handoff");
        }
    }
    latest["updatedAt"] = json!(now_iso());
    supervisor.write_plan(&latest)?;
    if latest["delegationOrigin"]["matterId"].is_null() {
        supervisor.emit_event(
            workspace_id,
            "session_resumed",
            target_id,
            json!({"planId": plan_id, "followUpEpoch": new_epoch}),
        );
    }
    Ok(decision)
}

/// Atomic turn-end check for any worker (`MatterRun` or `StandaloneWorker`).
/// Prevents `running <-> settled` 1ms race: if queued deliveries exist, claims
/// them and keeps the worker running instead of emitting a false settled state.
pub(crate) fn settle_or_drain_worker(
    data_home: &Path,
    workspace_id: &str,
    target_kind: DeliveryTargetKind,
    target_id: &str,
) -> Option<SettleOrContinueOutcome> {
    let actor = actor_for(data_home).ok()?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    actor
        .try_settle_or_continue(SettleOrContinueCmd {
            scope: workspace_id.to_owned(),
            target_kind,
            target_id: target_id.to_owned(),
            claim_owner: format!("worker:{}", std::process::id()),
            claim_ttl_ms: 120_000,
            now_ms,
            max_batch: 8,
        })
        .ok()
}

/// Persist an immutable `epoch >= 1` result row into `worker_epoch_results`
/// and emit a parent-bot awareness notification (`triggeredBy = "user_direct_followup"`
/// or `"parent_followup"`).
#[allow(clippy::too_many_arguments)]
pub fn record_followup_epoch_settlement(
    supervisor: &SessionSupervisor,
    workspace_id: &str,
    matter_id: &str,
    run_id: &str,
    session_id: &str,
    target_epoch: i64,
    triggered_by: &str,
    source_delivery_ids: &[String],
    execution_outcome: &str,
    report_artifact_path: Option<String>,
    report_artifact_sha256: Option<String>,
    delivery_mode: DeliveryMode,
) -> Result<WorkerEpochResultRow, ProjectError> {
    if target_epoch < 1 {
        return Err(ProjectError::code("invalid_input"));
    }
    let actor = actor_for(&supervisor.data_home)
        .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let digest_input = serde_json::to_vec(&(
        run_id,
        target_epoch,
        execution_outcome,
        &report_artifact_sha256,
        source_delivery_ids,
    ))
    .map_err(|_| ProjectError::code("invalid_input"))?;
    let evidence_digest = format!("{:x}", Sha256::digest(&digest_input));
    let result_id = format!("wer_{run_id}_e{target_epoch}");
    let row = WorkerEpochResultRow {
        result_id: result_id.clone(),
        scope: workspace_id.to_owned(),
        matter_id: matter_id.to_owned(),
        run_id: run_id.to_owned(),
        session_id: session_id.to_owned(),
        target_epoch,
        triggered_by: triggered_by.to_owned(),
        source_delivery_ids_json: serde_json::to_string(source_delivery_ids)
            .unwrap_or_else(|_| "[]".into()),
        evidence_digest,
        execution_outcome: execution_outcome.to_owned(),
        report_artifact_path: report_artifact_path.clone(),
        report_artifact_sha256,
        delivery_mode,
        parent_notified: false,
        ended_at: now_ms,
    };
    let saved = actor
        .record_worker_epoch_result(row)
        .map_err(|e| ProjectError::new("DELIVERY_STORE_ERROR", e.message))?;
    // Notify hosting Bot asynchronously via canonical workspace event.
    supervisor.emit_event(
        workspace_id,
        "worker_epoch_settled",
        session_id,
        json!({
            "matterId": matter_id,
            "runId": run_id,
            "resultId": saved.result_id,
            "targetEpoch": target_epoch,
            "triggeredBy": triggered_by,
            "executionOutcome": execution_outcome,
            "reportArtifactPath": report_artifact_path,
            "deliveryMode": delivery_mode.as_str(),
        }),
    );
    let _ = actor.mark_epoch_result_parent_notified(saved.result_id.clone());
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_checkpoint_is_not_a_pending_stop() {
        // The last progress event may still report running. The durable
        // outcome and ended_at in the run row take precedence.
        let mut plan = crate::supervisor::checkpoint::project(json!({
            "state": "committed", "resume": {}, "progress": {
                "phase": "running", "runner": {"status": "running"}
            },
            "run": {"state": "settled", "hostStatus": "interrupted",
                "executionMode": "read_only_research", "executionOutcome": "interrupted",
                "failureCode": "worker_exit_unconfirmed", "endedAt": 1798513755749_i64}
        }));
        assert_eq!(derive_session_status(&plan), "awaiting_outcome");
        assert_eq!(head_state_from_plan(&plan), DeliveryHeadState::Settled);
        plan["delegationOrigin"]["runtimeOutcome"] = json!("unknown");
        assert_eq!(
            head_state_from_plan(&plan),
            DeliveryHeadState::EffectUnknown
        );
        plan["delegationOrigin"]["supersededBy"] = json!("next");
        assert_eq!(head_state_from_plan(&plan), DeliveryHeadState::Superseded);
        let active = json!({"status":"executing","delegationOrigin":{"phase":"running","cancellation":{"phase":"stopping"}}});
        assert_eq!(head_state_from_plan(&active), DeliveryHeadState::Stopping);
    }

    #[test]
    fn redacted_handoff_summary_enforces_8kb_budget_and_redacts_secrets() {
        let plan = json!({
            "title": "Audit auth flow",
            "goal": "Check token handling",
            "delegationOrigin": {
                "lastWorkerOutput": format!("Found sk-live-secret1234567890abcdef and {}", "x".repeat(20_000))
            }
        });
        let (summary, bytes) = build_redacted_handoff_summary(
            Some(&plan),
            "Continue verifying retry logic with Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig",
        );
        assert!(bytes <= MAX_CONTEXT_HANDOFF_SUMMARY_BYTES);
        assert!(!summary.contains("sk-live-secret1234567890abcdef"));
        assert!(!summary.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(summary.contains("<worker_followup>"));
    }
}
