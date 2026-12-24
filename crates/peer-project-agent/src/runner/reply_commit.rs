use super::*;

fn unreported_wake_failures(
    supervisor: &SessionSupervisor,
    state: &TurnExecutionState,
    wake_events: &[Value],
) -> Vec<crate::WorkSessionSummary> {
    let mut failure_ids = HashSet::new();
    let mut interrupted_revisions = HashSet::new();
    for event in wake_events {
        let Some(id) = wake_event_session_id(event) else {
            continue;
        };
        let status = if event["kind"] == "session_ended" {
            event["payload"]["status"].as_str()
        } else {
            event["kind"].as_str()
        };
        if matches!(status, Some("failed" | "session_failed" | "interrupted")) {
            failure_ids.insert(id);
        }
        // An interrupted plan can project as paused or queued. The terminal event is
        // authoritative for that exact revision, even when that UI status differs.
        if status == Some("interrupted")
            && event["payload"]["initiatedBy"] != "user"
            && let Some(at) = event["at"].as_str()
        {
            interrupted_revisions.insert((id, at));
        }
    }
    if failure_ids.is_empty() && interrupted_revisions.is_empty() {
        return Vec::new();
    }
    supervisor
        .list_sessions(&state.workspace_id)
        .into_iter()
        .filter(|session| {
            let id = &session.session_id;
            ((failure_ids.contains(id.as_str()) && session.status == "failed")
                || interrupted_revisions.contains(&(id.as_str(), session.updated_at.as_str())))
                && !state.messaged_session_ids.contains(id)
                && !state.cancelled_session_ids.contains(id)
                && !state.prior_report_fact_keys.contains(&format!(
                    "session:{id}:{}:{}",
                    session.status, session.updated_at
                ))
        })
        .collect()
}

fn has_undelivered_wake_result(
    supervisor: &SessionSupervisor,
    state: &TurnExecutionState,
    wake_events: &[Value],
) -> bool {
    supervisor
        .list_sessions(&state.workspace_id)
        .iter()
        .any(|session| {
            let sid = &session.session_id;
            session.status == "result_ready"
                && wake_events.iter().any(|event| {
                    wake_event_session_id(event) == Some(sid)
                        && crate::wake_envelope::is_result_delivery_event(event)
                        && event["payload"]["deliveryRevision"]
                            .as_str()
                            .is_none_or(|revision| revision == session.updated_at)
                })
                && !state.messaged_session_ids.contains(sid)
                && !state.cancelled_session_ids.contains(sid)
                && !state
                    .prior_report_fact_keys
                    .contains(&crate::reply::result_fact_key(sid, &session.updated_at))
        })
}

pub(super) fn commit_natural_reply(
    data_home: &Path,
    supervisor: &SessionSupervisor,
    state: &mut TurnExecutionState,
    raw_text: &str,
    wake_events: &[Value],
) -> Result<NaturalReplyOutcome, ProjectError> {
    if state.reply_committed_id.is_some() || !state.waiting_session_ids.is_empty() {
        return Ok(NaturalReplyOutcome::NoReply);
    }
    let clean = strip_literal_tool_call_blocks(raw_text);
    let parsed = parse_quiet_reply(clean.trim());
    if state.autonomous_wake && parsed.is_pure_quiet {
        return Ok(NaturalReplyOutcome::QuietSettled);
    }
    if state.allow_quiet && parsed.is_pure_quiet {
        state.reply_committed_id = Some("silent".into());
        return Ok(NaturalReplyOutcome::QuietSettled);
    }
    if state.kind == "wake" && parsed.is_quiet {
        return Ok(
            if unreported_wake_failures(supervisor, state, wake_events).is_empty()
                && !has_undelivered_wake_result(supervisor, state, wake_events)
            {
                NaturalReplyOutcome::QuietSettled
            } else {
                NaturalReplyOutcome::NoReply
            },
        );
    }
    let mut text = if state.cross_project_observation {
        tool_preview::redacted_observation_reply(&parsed.leading_text)
    } else {
        parsed.leading_text
    };
    let mut generated_receipt = false;
    if state.kind == "user" && (parsed.is_pure_quiet || text.is_empty()) {
        let has_work =
            !state.spawned_session_ids.is_empty() || !state.messaged_session_ids.is_empty();
        let has_matter_change = !state.matter_changes.is_empty();
        if state.autonomous_wake && (has_work || has_matter_change) {
            return Ok(NaturalReplyOutcome::QuietSettled);
        }
        if !has_work && !has_matter_change && state.published_interactive_refs.is_empty() {
            return Ok(NaturalReplyOutcome::NeedsRepair(if state.autonomous_wake {
                "This is an autonomous progression wake; advance the next step and output NO_REPLY, or deliver a concise final summary/blocker to the user."
            } else {
                "This is a direct user message; NO_REPLY is only allowed on background wake turns. Please answer the user directly."
            }));
        }
        let user_text = state
            .user_anchor_candidates
            .iter()
            .find(|candidate| state.current_input_anchors.contains(&candidate.message_id))
            .map(|candidate| candidate.text.as_str())
            .unwrap_or("");
        let is_zh = user_text.chars().any(|ch| matches!(ch, '㐀'..='鿿'));
        generated_receipt = true;
        text = match (has_work, has_matter_change, is_zh) {
            (true, _, true) => "已安排后台处理，有结果我第一时间告诉你。",
            (true, _, false) => "I’ve started working on this in the background and will share the result when it’s ready.",
            (false, true, true) => "已更新任务书。",
            (false, true, false) => "I’ve updated the Matter.",
            (false, false, true) => "已为你整理好下方交互视图。",
            (false, false, false) => "I’ve put together the interactive view below.",
        }.to_owned();
    }
    if text.is_empty() {
        return Ok(if state.post_reply_rejected {
            NaturalReplyOutcome::NeedsRepair(
                "Your previous structured reply was rejected. Use the tool diagnostics to correct it, or deliver your final reply directly in natural language.",
            )
        } else {
            NaturalReplyOutcome::NoReply
        });
    }
    let sources: Vec<_> = wake_events
        .iter()
        .filter_map(|event| {
            let kind = event["kind"].as_str()?;
            let relevant = matches!(
                kind,
                "report_available"
                    | "stalled"
                    | "needs_user"
                    | "worker_question"
                    | "result_ready"
                    | "session_completed"
                    | "failed"
                    | "session_failed"
            ) || (kind == "session_ended"
                && event["payload"]["status"] != "cancelled");
            if relevant {
                wake_event_session_id(event)
            } else {
                None
            }
        })
        .collect();
    let turn_id = state.turn_id.clone();
    let delivery = commit_composed_reply(
        &json!({"text": text, "sources": sources}),
        data_home,
        supervisor,
        state,
        &turn_id,
        if generated_receipt {
            ReplyOrigin::DispatchReceipt
        } else {
            ReplyOrigin::Natural
        },
    )
    .map_err(|failure| failure.err)?;
    Ok(
        if delivery["suppressed"] == true || delivery["queuedForDigest"] == true {
            NaturalReplyOutcome::NoReply
        } else {
            NaturalReplyOutcome::Committed(
                delivery["committedContent"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or(text),
            )
        },
    )
}

pub(super) fn commit_wake_failure_notice(
    data_home: &Path,
    supervisor: &SessionSupervisor,
    state: &mut TurnExecutionState,
    wake_events: &[Value],
) -> Result<(), ProjectError> {
    let failed = unreported_wake_failures(supervisor, state, wake_events);
    if failed.is_empty() {
        return Ok(());
    }
    let mut details = Vec::new();
    let mut sources = Vec::new();
    for summary in failed {
        let reason = supervisor
            .read_report(&state.workspace_id, &summary.session_id)
            .ok()
            .and_then(|report| report.failure_detail.or(report.failure_code))
            .filter(|detail| memory_secret_reason(detail).is_none())
            .unwrap_or_else(|| "执行异常中断".to_owned());
        let title: String = summary.title.chars().take(200).collect();
        let reason: String = reason.chars().take(240).collect();
        details.push(format!("- 「{title}」：{reason}"));
        sources.push(summary.session_id);
    }
    let text = format!("以下任务没能顺利跑完：\n{}", details.join("\n"));
    let id = format!("wake-fallback-{}", state.turn_id);
    commit_composed_reply(
        &json!({"text": text, "sources": sources, "proactive": true}),
        data_home,
        supervisor,
        state,
        &id,
        ReplyOrigin::FailureNotice,
    )
    .map_err(|failure| failure.err)?;
    Ok(())
}

pub(super) fn push_public_update(updates: &mut Vec<Value>, total_chars: &mut usize, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || updates.len() >= MAX_PUBLIC_UPDATES
        || *total_chars >= MAX_STREAM_TEXT_BYTES
    {
        return;
    }
    let remaining = MAX_STREAM_TEXT_BYTES - *total_chars;
    let clipped: String = trimmed.chars().take(remaining).collect();
    if clipped.is_empty() {
        return;
    }
    *total_chars += clipped.chars().count();
    let role = if updates.is_empty() {
        "opening"
    } else {
        "narration"
    };
    updates.push(json!({
        "id": format!("text-{}", updates.len() + 1),
        "role": role,
        "text": clipped,
    }));
}
