use super::*;

fn session_in_current_list(session: &BotListSession) -> Option<bool> {
    if let Some(ref follow_up) = session.follow_up {
        if follow_up.reason == "obligation_indexed" {
            return None;
        }
        return Some(follow_up.in_current_list);
    }
    Some(
        !TERMINAL_SESSION_STATUSES.contains(&session.status.as_str()) && session.status != "paused",
    )
}

fn active_session_rank(session: &BotListSession) -> u8 {
    if let Some(ref follow_up) = session.follow_up {
        if follow_up.owner == "user" {
            return 0;
        }
        if follow_up.reason == "verification_failed" {
            return 1;
        }
    }
    match session.status.as_str() {
        "waiting_user" => 0,
        "failed" => 1,
        "result_ready" => 2,
        "verifying" => 3,
        "running" | "starting" => 4,
        "waiting_agent" | "stopping" | "awaiting_outcome" => 5,
        "queued" => 6,
        _ => 7,
    }
}

pub fn project_bot_list_item(
    profile: BotProfile,
    last_message: Option<&BotListMessage>,
    sessions: &[BotListSession],
    attention: &[AttentionItem],
    read_cursor: Option<&str>,
) -> BotListItem {
    let owner_key = |s: &BotListSession| {
        (
            s.matter_owner.is_some(),
            s.matter_owner
                .as_ref()
                .map_or_else(|| s.session_id.clone(), |owner| owner.matter_id.clone()),
        )
    };
    let running = sessions
        .iter()
        .filter(|s| RUNNING_STATUSES.contains(&s.status.as_str()))
        .map(owner_key)
        .collect::<HashSet<_>>()
        .len();
    let mut active_sessions: Vec<BotListSession> = Vec::new();
    let mut history = HashSet::new();
    for session in sessions {
        match session_in_current_list(session) {
            Some(true) => active_sessions.push(session.clone()),
            Some(false) => {
                history.insert(owner_key(session));
            }
            None => {}
        }
    }
    active_sessions.sort_by(|a, b| {
        active_session_rank(a)
            .cmp(&active_session_rank(b))
            .then_with(|| {
                let ta = a.updated_at.as_deref().and_then(parse_iso_ms).unwrap_or(0);
                let tb = b.updated_at.as_deref().and_then(parse_iso_ms).unwrap_or(0);
                tb.cmp(&ta)
            })
    });
    let mut active_owners = HashSet::new();
    active_sessions.retain(|session| active_owners.insert(owner_key(session)));
    let active_session_total = active_sessions.len();
    let history_session_total = history.difference(&active_owners).count();
    active_sessions.truncate(20);
    let unread = match last_message {
        Some(msg)
            if msg.role == "assistant"
                && msg.count_unread != Some(false)
                && read_cursor.is_none_or(|c| msg.at.as_str() > c) =>
        {
            1
        }
        _ => 0,
    };
    let mut latest = String::new();
    for candidate in
        std::iter::once(last_message.map(|m| m.activity_at.as_deref().unwrap_or(&m.at)))
            .chain(std::iter::once(profile.updated_at.as_deref()))
            .chain(sessions.iter().map(|s| s.updated_at.as_deref()))
            .flatten()
    {
        if !candidate.is_empty() && (latest.is_empty() || candidate > latest.as_str()) {
            latest = candidate.to_owned();
        }
    }
    let attention_expires_at = attention
        .iter()
        .filter_map(|a| {
            a.expires_at
                .as_deref()
                .and_then(|s| parse_iso_ms(s).map(|ms| (ms, s)))
        })
        .min_by_key(|(ms, _)| *ms)
        .map(|(_, s)| s.to_owned());
    BotListItem {
        bot_id: profile.registration_id.clone(),
        logical_conversation_id: None,
        workspace_id: profile.workspace_id.clone(),
        profile,
        preview: last_message.map(|m| m.text.clone()).unwrap_or_default(),
        last_preview_card: last_message.and_then(|m| m.preview_card.clone()),
        last_active_at: latest,
        state: BotRowState {
            needs_you: attention.len(),
            attention_expires_at,
            unread,
            running,
            agent_status: None,
        },
        active_sessions,
        active_session_total,
        history_session_total,
        active_runtime_binding: None,
    }
}

pub fn sort_bot_list(mut items: Vec<BotListItem>) -> Vec<BotListItem> {
    items.sort_by(|a, b| {
        let ta = parse_iso_ms(&a.last_active_at).unwrap_or(0);
        let tb = parse_iso_ms(&b.last_active_at).unwrap_or(0);
        tb.cmp(&ta)
    });
    items
}

pub fn filter_bot_list(items: Vec<BotListItem>, filter: &BotListFilter) -> Vec<BotListItem> {
    let query = filter
        .query
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    items
        .into_iter()
        .filter(|item| {
            if filter.needs_you_only && item.state.needs_you == 0 {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            let hay = format!("{}\n{}", item.profile.display_name, item.preview).to_lowercase();
            hay.contains(&query)
        })
        .collect()
}
