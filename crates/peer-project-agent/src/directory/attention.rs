use super::*;

/// Computes open/answered/expired/superseded state for reply questions (ADR 100).
pub fn project_reply_questions(
    messages: &[Value],
    now_ms: i64,
) -> HashMap<String, ReplyQuestionStatus> {
    let mut out: HashMap<String, ReplyQuestionStatus> = HashMap::new();
    let mut open_ids: Vec<String> = Vec::new();
    for msg in messages {
        if msg.get("_compaction").is_some_and(Value::is_object)
            || msg.get("compaction").is_some_and(Value::is_object)
        {
            continue;
        }
        let kind = message_kind(msg);
        if kind == "user_input" || (kind.is_empty() && msg["role"] == "user") {
            let user_id = msg["id"].as_str().map(str::to_owned);
            if let Some(raw_target) = msg["answerTo"].as_str() {
                let target = raw_target
                    .strip_prefix("card:question:reply:")
                    .unwrap_or(raw_target);
                if let Some(status) = out.get_mut(target) {
                    status.state = QuestionState::Answered;
                    status.answered_by = user_id.clone();
                }
                open_ids.retain(|id| id != target);
            } else {
                // Ordinary subsequent user message supersedes any older open conversational question.
                for id in open_ids.drain(..) {
                    if let Some(status) = out.get_mut(&id)
                        && status.state == QuestionState::Open
                    {
                        status.state = QuestionState::Superseded;
                    }
                }
            }
            continue;
        }
        if kind == "agent_reply" || (kind.is_empty() && msg["role"] == "assistant") {
            for id in open_ids.drain(..) {
                if let Some(status) = out.get_mut(&id)
                    && status.state == QuestionState::Open
                {
                    status.state = QuestionState::Superseded;
                }
            }
            if msg["question"].is_object() {
                let Some(id) = msg["id"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let explicitly_answered = msg["question"]["answered"].as_bool() == Some(true);
                let expired = msg["question"]["expiresAt"]
                    .as_str()
                    .and_then(parse_iso_ms)
                    .is_some_and(|exp| exp <= now_ms);
                let state = if explicitly_answered {
                    QuestionState::Answered
                } else if expired {
                    QuestionState::Expired
                } else {
                    QuestionState::Open
                };
                out.insert(
                    id.to_owned(),
                    ReplyQuestionStatus {
                        message_id: id.to_owned(),
                        state,
                        answered_by: None,
                    },
                );
                if state == QuestionState::Open {
                    open_ids.push(id.to_owned());
                }
            }
        }
    }
    out
}

/// Extends [`project_reply_questions`] with durably queued (not yet consumed)
/// `InputQueue` items so attention badges, cards, and submit validation share one
/// authoritative view of question closure even while a workspace tick holds the lock.
pub fn project_reply_questions_with_queued(
    messages: &[Value],
    queued: &[QueuedInputMeta],
    now_ms: i64,
) -> HashMap<String, ReplyQuestionStatus> {
    let mut out = project_reply_questions(messages, now_ms);
    if queued.is_empty() || !out.values().any(|s| s.state == QuestionState::Open) {
        return out;
    }
    let mut present_input_ids: HashSet<&str> = HashSet::new();
    let mut open_created_at: HashMap<&str, Option<i64>> = HashMap::new();
    for msg in messages {
        if let Some(iid) = msg["inputId"].as_str().filter(|s| !s.is_empty()) {
            present_input_ids.insert(iid);
        }
        if let Some(id) = msg["id"].as_str().filter(|s| !s.is_empty()) {
            if let Some(stripped) = id.strip_prefix("input-")
                && !stripped.is_empty()
            {
                present_input_ids.insert(stripped);
            }
            if out
                .get(id)
                .is_some_and(|st| st.state == QuestionState::Open)
            {
                open_created_at.insert(id, msg["createdAt"].as_str().and_then(parse_iso_ms));
            }
        }
    }
    for item in queued {
        if present_input_ids.contains(item.input_id.as_str()) {
            continue;
        }
        if let Some(raw_target) = item
            .answer_to
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let target = raw_target
                .strip_prefix("card:question:reply:")
                .unwrap_or(raw_target);
            if let Some(status) = out.get_mut(target)
                && status.state == QuestionState::Open
            {
                status.state = QuestionState::Answered;
                status.answered_by = Some(format!("input-{}", item.input_id));
            }
        } else {
            let input_ms = parse_iso_ms(&item.created_at);
            for (qid, status) in &mut out {
                if status.state != QuestionState::Open {
                    continue;
                }
                let q_ms = open_created_at.get(qid.as_str()).copied().flatten();
                let supersedes = match (q_ms, input_ms) {
                    (Some(q), Some(i)) => q <= i,
                    _ => true,
                };
                if supersedes {
                    status.state = QuestionState::Superseded;
                }
            }
        }
    }
    out
}

/// True when `answer_to` is already answered in either canonical parent messages
/// or durably queued unconsumed inputs.
pub fn is_answer_recorded(messages: &[Value], queued: &[QueuedInputMeta], answer_to: &str) -> bool {
    messages
        .iter()
        .any(|m| m["answerTo"].as_str() == Some(answer_to))
        || queued
            .iter()
            .any(|q| q.answer_to.as_deref().map(str::trim) == Some(answer_to))
}

pub fn project_bot_attention(
    profile: &BotProfile,
    messages: &[Value],
    sessions: &[BotListSession],
    approvals: &[Value],
    now_ms: i64,
) -> Vec<AttentionItem> {
    project_bot_attention_with_cards(profile, messages, sessions, approvals, &[], &[], now_ms)
}

pub fn project_bot_attention_with_cards(
    profile: &BotProfile,
    messages: &[Value],
    sessions: &[BotListSession],
    approvals: &[Value],
    task_question_cards: &[Value],
    card_resolutions: &[cards::CardResolution],
    now_ms: i64,
) -> Vec<AttentionItem> {
    project_bot_attention_with_cards_and_queued(
        profile,
        messages,
        &[],
        sessions,
        approvals,
        task_question_cards,
        card_resolutions,
        now_ms,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn project_bot_attention_with_cards_and_queued(
    profile: &BotProfile,
    messages: &[Value],
    queued: &[QueuedInputMeta],
    sessions: &[BotListSession],
    approvals: &[Value],
    task_question_cards: &[Value],
    card_resolutions: &[cards::CardResolution],
    now_ms: i64,
) -> Vec<AttentionItem> {
    let sessions_by_id: HashMap<&str, &BotListSession> = sessions
        .iter()
        .map(|s| (s.session_id.as_str(), s))
        .collect();
    let question_states = project_reply_questions_with_queued(messages, queued, now_ms);
    let replies: Vec<&Value> = messages
        .iter()
        .filter(|msg| {
            msg["id"]
                .as_str()
                .and_then(|id| question_states.get(id))
                .is_some_and(|st| st.state == QuestionState::Open)
        })
        .collect();

    let mut pending_approvals: Vec<&Value> = Vec::new();
    let mut pending_sessions = HashSet::new();
    for approval in approvals {
        let state = approval["state"].as_str().unwrap_or("");
        if !matches!(state, "open" | "stale") {
            continue;
        }
        if approval["kind"] == "image_read_grant" || ApprovalStore::is_project_turn(approval) {
            continue;
        }
        let session_id = approval["sessionId"].as_str();
        if let Some(sid) = session_id
            && let Some(sess) = sessions_by_id.get(sid)
            && TERMINAL_SESSION_STATUSES.contains(&sess.status.as_str())
        {
            continue;
        }
        if approval["deadlineAt"]
            .as_str()
            .and_then(parse_iso_ms)
            .is_some_and(|dl| dl <= now_ms)
        {
            continue;
        }
        if approval["approvalId"].as_str().is_none_or(|s| s.is_empty()) {
            continue;
        }
        if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
            pending_sessions.insert(sid.to_owned());
        }
        pending_approvals.push(approval);
    }

    let mut pending_confirmations: Vec<cards::ConfirmCardInput> = Vec::new();
    for session in sessions {
        if session.matter_owner.is_some() || pending_sessions.contains(&session.session_id) {
            continue;
        }
        let needs_confirm = session.status == "result_ready"
            && session
                .result_confirmation_required
                .unwrap_or_else(|| profile.acceptance_policy_str() == "confirm");
        if needs_confirm {
            pending_confirmations.push(cards::ConfirmCardInput {
                session_id: session.session_id.clone(),
                summary: session.title.clone(),
                accepted: false,
                needs_confirm: None,
            });
        }
    }

    let mut all_cards = cards::project_cards(
        &profile.workspace_id,
        &replies,
        &pending_approvals,
        &pending_confirmations,
        &[],
        card_resolutions,
    )
    .unwrap_or_default();

    for card in task_question_cards {
        if card["kind"].as_str() != Some("question") {
            continue;
        }
        let Some(sid) = card["refs"]["sessionId"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        if card["refs"]["replyMessageId"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
        {
            continue;
        }
        if let Some(sess) = sessions_by_id.get(sid)
            && TERMINAL_SESSION_STATUSES.contains(&sess.status.as_str())
        {
            continue;
        }
        all_cards.push(card.clone());
    }

    let mut items = Vec::new();
    for card in all_cards {
        if card["resolvedState"].as_str() == Some("resolved") {
            continue;
        }
        let Some(actions) = card["actions"].as_array() else {
            continue;
        };
        if actions.is_empty() {
            continue;
        }
        let Some(card_id) = card["cardId"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let reply_msg_id = card["refs"]["replyMessageId"].as_str();
        let message = reply_msg_id.and_then(|rid| {
            replies
                .iter()
                .copied()
                .find(|m| m["id"].as_str().or_else(|| m["messageId"].as_str()) == Some(rid))
        });
        let card_approval_id = card["refs"]["approvalId"].as_str();
        let approval = card_approval_id.and_then(|aid| {
            pending_approvals
                .iter()
                .copied()
                .find(|a| a["approvalId"].as_str() == Some(aid))
        });

        let kind = match card["kind"].as_str().unwrap_or("") {
            "question" => AttentionKind::Question,
            "confirm_result" => AttentionKind::Confirmation,
            _ => AttentionKind::Approval,
        };
        let raw_title = message
            .and_then(|m| {
                m["question"]["prompt"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| m["questionContext"].as_str().filter(|s| !s.is_empty()))
                    .or_else(|| m["content"].as_str().filter(|s| !s.is_empty()))
            })
            .or_else(|| card["content"].as_str().filter(|s| !s.is_empty()))
            .unwrap_or("");
        let title: String = raw_title.chars().take(2000).collect();

        let created_at = message
            .and_then(|m| m["createdAt"].as_str().filter(|s| !s.is_empty()))
            .or_else(|| approval.and_then(|a| a["createdAt"].as_str().filter(|s| !s.is_empty())))
            .map(str::to_owned);
        let expires_at = message
            .and_then(|m| {
                m["question"]["expiresAt"]
                    .as_str()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| approval.and_then(|a| a["deadlineAt"].as_str().filter(|s| !s.is_empty())))
            .map(str::to_owned);
        let message_id = message
            .and_then(|m| m["id"].as_str().filter(|s| !s.is_empty()))
            .map(str::to_owned);
        let session_id = card["refs"]["sessionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        items.push(AttentionItem {
            id: card_id.to_owned(),
            workspace_id: profile.workspace_id.clone(),
            bot_name: profile.display_name.clone(),
            kind,
            title,
            created_at,
            expires_at,
            message_id,
            session_id,
            card: Some(card),
        });
    }

    for session in sessions {
        if session.matter_owner.is_none()
            && session.completion_review_required
            && !pending_sessions.contains(&session.session_id)
        {
            items.push(AttentionItem {
                id: format!("completion:{}", session.session_id),
                workspace_id: profile.workspace_id.clone(),
                bot_name: profile.display_name.clone(),
                kind: AttentionKind::Confirmation,
                title: session.title.clone(),
                created_at: None,
                expires_at: None,
                message_id: None,
                session_id: Some(session.session_id.clone()),
                card: None,
            });
        }
    }

    // Deduplicate preserving last entry for each `id`, matching JS `Map` insertion.
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    let mut deduped: Vec<AttentionItem> = Vec::with_capacity(items.len());
    for item in items {
        if let Some(&pos) = index_by_id.get(&item.id) {
            deduped[pos] = item;
        } else {
            index_by_id.insert(item.id.clone(), deduped.len());
            deduped.push(item);
        }
    }
    deduped
}
