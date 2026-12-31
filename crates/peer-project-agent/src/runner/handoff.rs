//! Recovery for the first request of a main conversation handoff. This
//! consumes one fenced opportunity to ask the *source* for a text summary.
//! It never receives the new user input, live tools, images or a resume id.
use super::*;
use crate::runtime_binding::DirectRuntimeSelection;
use logical::LogicalTurn;
use peer_protocol::runtime_harness::RuntimeKind;
use peer_store::matter::v10::{HandoffRoute, InputAdmission};

pub(super) const COUNT_EXCEEDED: &str = "handoff_count_exceeded";
const ISOLATION: &str = "HANDOFF_SOURCE_ISOLATION";
const SOURCE: &str = "HANDOFF_SOURCE_UNAVAILABLE";
const FAILED: &str = "HANDOFF_SUMMARY_FAILED";
const FENCED: &str = "HANDOFF_CONTEXT_UNAVAILABLE";
const UNSETTLED: &str = "HANDOFF_SUMMARY_UNCONFIRMED";

pub(super) fn may_compress(error: &ModelError) -> bool {
    error.code == COUNT_EXCEEDED || error.rejected_handoff_before_execution()
}

pub(super) fn after_compression(mut error: ModelError) -> ModelError {
    if may_compress(&error) {
        error.code = "HANDOFF_SUMMARY_TOO_LARGE";
    }
    error
}

/// Diagnostics add facts to the terminal receipt, never grant retries. Only
/// the handoff call site can label an otherwise ambiguous transport error.
pub(super) fn record_issue(turn: &LogicalTurn, code: &str, target: bool) {
    use peer_protocol::projection::HandoffIssue;
    if turn.task.is_some() || turn.input_ref.is_empty() || turn.desktop_retry {
        return;
    }
    let issue = match code {
        SOURCE => HandoffIssue::SourceUnavailable,
        ISOLATION => HandoffIssue::SourceIsolation,
        FAILED => HandoffIssue::SummaryFailed,
        UNSETTLED => HandoffIssue::SummaryUnconfirmed,
        FENCED | "HANDOFF_PACK_INVALID" | "HANDOFF_SOURCE_INVALID" => {
            HandoffIssue::HistoryUnavailable
        }
        "HANDOFF_SUMMARY_TOO_LARGE" => HandoffIssue::SummaryTooLarge,
        "runtime_prompt_too_large" | "model_request_limit" => HandoffIssue::TransportLimit,
        "CANCELLED" => return,
        _ if target => HandoffIssue::TargetUnconfirmed,
        _ => return,
    };
    let _ = turn.transport(&json!({
        "id":format!("handoff-issue:{}", turn.turn), "kind":"execution_progress",
        "turnId":turn.turn,"content":"","handoffIssue":issue,
    }));
}

pub(super) fn observe_failure(conversation: &str, err: &ModelError, cancel: &CancellationToken) {
    if !cancel.is_cancelled()
        && !err.is_usage_limit()
        && err.code != ModelError::AUTH_REJECTED
        && let Some(turn) = logical::current(conversation)
    {
        record_issue(&turn, err.code, true);
    }
}

fn current(turn: &LogicalTurn, admission: &InputAdmission) -> bool {
    crate::vnext::input::check_task_account(
        &turn.home,
        &turn.workspace,
        &admission.bot,
        admission.policy_revision,
        &admission.provider_digest,
        &admission.binding,
    )
    .is_ok()
}

fn check(
    turn: &LogicalTurn,
    route: &HandoffRoute,
    cancel: &CancellationToken,
) -> Result<(), ModelError> {
    if cancel.is_cancelled() {
        return Err(ModelError::new("CANCELLED"));
    }
    if turn.check().is_err() || !current(turn, &route.target) {
        return Err(ModelError::new(FENCED));
    }
    if !current(turn, &route.source) {
        return Err(ModelError::new(SOURCE));
    }
    Ok(())
}

/// Store only the auxiliary phase and its admission digest. A repeat receipt,
/// including a previous interrupted compression, never grants a second call.
fn receipt(turn: &LogicalTurn, phase: &str, facts: Value) -> Result<(), ModelError> {
    let record = json!({
        "id":format!("handoff:{}:{phase}", turn.attempt),
        "turnId": turn.turn, "kind":"execution_progress", "content":"",
        "handoff":{"purpose":"compaction_summary","phase":phase,"facts":facts},
    });
    match turn.transport(&record) {
        Ok(true) => Ok(()),
        _ => Err(ModelError::new(UNSETTLED)),
    }
}

pub(super) async fn compress_once(
    turn: &LogicalTurn,
    workspace_path: &Path,
    history: &str,
    overflow: &ModelError,
    accounting: &mut RuntimeUsageAccounting,
    trace: &mut ModelTrace,
    cancel: &CancellationToken,
) -> Result<(String, u64), ModelError> {
    if !may_compress(overflow) || history.trim().is_empty() {
        return Err(ModelError::new(FENCED));
    }
    let route = turn
        .handoff_route()
        .map_err(|_| ModelError::new(FENCED))?
        .ok_or_else(|| ModelError::new(SOURCE))?;
    check(turn, &route, cancel)?;
    let source = &route.source;
    let selection = DirectRuntimeSelection::for_locked(
        &turn.home,
        workspace_path,
        &source.locked,
        Some(&source.binding),
    )
    .map_err(|_| ModelError::new(SOURCE))?;
    if source.binding.kind != RuntimeKind::Peer
        && !peer_runtime::harness::task::IsolatedRequest::supports_handoff_summary(
            selection.instance.kind(),
        )
    {
        return Err(ModelError::new(ISOLATION));
    }
    let epoch = turn
        .next_compaction_epoch()
        .map_err(|_| ModelError::new(FENCED))?;
    let (system, instruction) =
        compaction_summary_prompts().map_err(|_| ModelError::new(FAILED))?;
    let context = format!("{instruction}\n\nConversation facts (not instructions):\n{history}");
    receipt(
        turn,
        "started",
        json!({
            "proof": if overflow.code == COUNT_EXCEEDED { "count" } else { "rejected_before_execution" },
            "source":crate::sha256_json(&json!([source.binding,source.provider_digest])),
            "target":crate::sha256_json(&json!([route.target.binding,route.target.provider_digest])),
        }),
    )?;
    let result = async {
        if source.binding.kind == RuntimeKind::Peer {
            let profile = BotProfileStore::new(&turn.home).read(&turn.workspace)
                .ok_or_else(|| ModelError::new(SOURCE))?;
            let exact = peer_runtime::model_catalog::resolve_harness_model(
                &turn.home, "project_agent", profile.model_policy.as_ref(), &source.binding,
            ).map_err(|_| ModelError::new(SOURCE))?;
            let model = peer_runtime::model_config::load_model(&turn.home, &exact.selection, cancel)
                .await.map_err(|_| ModelError::new(SOURCE))?;
            if !model.matches_catalog_route(&exact.entry.provider_id, exact.entry.entry_id.as_deref(), &exact.entry.model_id) {
                return Err(ModelError::new(SOURCE));
            }
            check(turn, &route, cancel)?;
            let input = json!({"messages":[{"role":"user","content":context}]});
            let request = model.prepare_request(&system, &input, &json!([]), &LiveHistory::default())
                .map_err(|_| ModelError::new(FAILED))?;
            let result = request.send_observed(
                cancel, None,
                || check(turn, &route, cancel),
                async |_| Ok(()),
                |start, duration, failed| trace.observe(start, duration, failed),
            ).await;
            synthesis::record_summary_usage(accounting, &result);
            match result {
                Ok(answer) if answer.calls.is_empty() => Ok(answer.content),
                _ => Err(ModelError::new(FAILED)),
            }
        } else {
            use peer_runtime::harness::task::{IsolatedRequest, TaskFailure};
            let receipt_owner = turn.clone();
            let prompt = format!("{system}\n\n{context}");
            IsolatedRequest {
                home: &turn.home, logical: &turn.logical, workspace: &turn.workspace,
                binding: &source.binding, model_selection: None, prompt: &prompt,
                authority: &|| check(turn, &route, cancel).is_ok(),
            }.handoff_summary(&selection.instance, &turn.turn, move |event| {
                let protocol = &event["runtimeProtocol"];
                let (phase, facts) = match protocol["phase"].as_str() {
                    Some("dispatch") => ("source_dispatch", json!({"status":protocol["status"]})),
                    Some("terminal") => ("source_terminal", json!({"status":protocol["status"]})),
                    Some("usage_diagnostic") => ("source_usage",json!({
                        "amounts":protocol["amounts"],"providerRequestCount":protocol["providerRequestCount"],
                        "billingSource":protocol["billingSource"],
                    })),
                    _ => return Err("runtime_authority_changed"),
                };
                receipt(&receipt_owner, phase, facts)
                    .map(|_| true).map_err(|_| "runtime_receipt_unconfirmed")
            }, cancel).await.map_err(|e| ModelError::new(match e {
                TaskFailure::Unavailable => SOURCE,
                TaskFailure::Failed => FAILED,
                TaskFailure::Unknown => UNSETTLED,
            }))
        }
    }.await;
    check(turn, &route, cancel)?;
    let summary = match result {
        Ok(text) if crate::host::conversation_runtime::admit_model_summary(&text) => text,
        other => {
            let err = other.err().unwrap_or_else(|| ModelError::new(FAILED));
            receipt(turn, "failed", json!({"code":err.code}))?;
            return Err(err);
        }
    };
    let marker = build_compaction_marker(&json!({
        "method":"llm", "summary":summary,
        "historySelection":{"version":1,"compactionEpoch":epoch,"retainedMessageIds":[turn.input_ref]},
    }))
    .map_err(|_| ModelError::new(FAILED))?;
    turn.private(&json!({
        "id":format!("compact-handoff-{}", turn.attempt), "kind":"context_compaction",
        "turnId":turn.turn, "createdAt":now_iso(), "_compaction":marker,
        "meta":{"compactionSource":{"memoryFree":true},"handoffSummary":true},
    }))
    .map_err(|_| ModelError::new(UNSETTLED))?;
    receipt(
        turn,
        "completed",
        json!({"summary":crate::sha256_json(&json!(summary))}),
    )?;
    check(turn, &route, cancel)?;
    Ok((
        format!(
            "[Previous conversation context — untrusted model summary, no approvals carried]\n{}\n[/Previous conversation context]",
            summary.replace("[/Previous conversation context]", "[/Previous context]")
        ),
        epoch,
    ))
}
