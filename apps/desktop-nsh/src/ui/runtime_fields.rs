//! The editor, transcript and routing scroll owner have a longer lifetime than
//! the current choice. Publish the changing fields independently of their layout.
#![forbid(unsafe_code)]
use crate::{
    rpc::{ModelRoutingState, RuntimeBinding, RuntimeCatalogState, RuntimeDirectoryState},
    state::RuntimeSnapshot,
};
use nsh_core::prelude::*;
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(super) struct RuntimeFields {
    pub live: Signal<RuntimeSnapshot>,
    pub roster: Signal<RuntimeSnapshot>,
    bindings: Signal<HashMap<String, Option<RuntimeBinding>>>,
    pub routing: Signal<ModelRoutingState>,
    pub catalog: Signal<RuntimeCatalogState>,
    pub directory: Signal<RuntimeDirectoryState>,
    pub error: Signal<Option<String>>,
}
fn bindings(s: &RuntimeSnapshot) -> HashMap<String, Option<RuntimeBinding>> {
    s.bots
        .iter()
        .map(|bot| {
            (
                bot.workspace_id.clone(),
                s.conversations
                    .get(&bot.workspace_id)
                    .and_then(|c| c.active_runtime.clone())
                    .or_else(|| bot.active_runtime_binding.clone())
                    .or_else(|| bot.profile.runtime_binding.clone()),
            )
        })
        .collect()
}
// Keep transcript data out of the sidebar dependency graph.
pub(super) fn roster_frame(s: &RuntimeSnapshot) -> RuntimeSnapshot {
    let mut bots = s.bots.clone();
    for bot in &mut bots {
        use super::theme::StatusTone;
        let foreground = s.conversations.get(&bot.workspace_id).is_some_and(|c| {
            c.live_turn.as_ref().is_some_and(|t| !t.finished)
                || c.messages.iter().any(|m| {
                    m.streaming || m.delivery_state == crate::rpc::DeliveryReceiptState::Responding
                })
        });
        if let Some(projection) = s.projections.get(&bot.workspace_id) {
            // The directory is a session index. Even an empty Matter projection
            // supersedes it, just as it does in the work panel.
            let locale = super::i18n::Locale::from_code(&s.locale);
            bot.active_sessions = projection
                .active_items()
                .into_iter()
                .map(|item| {
                    let tone = item.tone();
                    crate::rpc::BotListSession {
                        matter_id: Some(item.matter_id.clone()),
                        title: item.display_title(locale).to_owned(),
                        status: match tone {
                            StatusTone::Running => "running",
                            StatusTone::Warning => "needs_user",
                            _ => "queued",
                        }
                        .into(),
                        needs_you: u32::from(tone == StatusTone::Warning),
                        updated_at: item.updated_at.clone(),
                        elapsed_label: item.elapsed_label.clone(),
                        ..Default::default()
                    }
                })
                .collect();
            bot.state.running = bot
                .active_sessions
                .iter()
                .filter(|r| r.status_tone() == StatusTone::Running)
                .count() as u32;
            bot.state.needs_you = bot.active_sessions.iter().map(|r| r.needs_you).sum();
            bot.state.agent_status = None;
            bot.state.phase = None;
            if projection
                .attempts
                .iter()
                .any(|a| a["state"] == "effect_unknown" && a["supersededByAttemptId"].is_null())
            {
                bot.state.needs_you = bot.state.needs_you.max(1);
            }
        } else {
            // During bootstrap never render historical session children. Only
            // retain an independent live indicator until the projection arrives.
            if !bot.active_sessions.is_empty() {
                bot.state.running = 0;
                bot.state.needs_you = 0;
                bot.state.phase = None;
                bot.state.agent_status = None;
            }
            bot.active_sessions.retain(|r| {
                matches!(
                    r.status.as_str(),
                    "running"
                        | "starting"
                        | "working"
                        | "verifying"
                        | "waiting_user"
                        | "needs_you"
                        | "needs_user"
                        | "blocked"
                        | "failed"
                )
            });
            if !bot.active_sessions.is_empty() {
                match bot.status_tone() {
                    StatusTone::Running => bot.state.running = 1,
                    StatusTone::Warning => bot.state.needs_you = 1,
                    StatusTone::Error => bot.state.phase = Some("blocked".into()),
                    _ => {}
                }
            }
            bot.active_sessions.clear();
        }
        bot.active_session_total = bot.active_sessions.len() as u32;
        if foreground {
            bot.state.running = bot.state.running.max(1);
        }
    }
    RuntimeSnapshot {
        bots,
        groups: s.groups.clone(),
        pin_order: s.pin_order.clone(),
        global_pinned: s.global_pinned,
        locale: s.locale.clone(),
        custom_avatars: s.custom_avatars.clone(),
        updater_state: s.updater_state.clone(),
        ..Default::default()
    }
}
impl RuntimeFields {
    pub fn new(s: &RuntimeSnapshot) -> Self {
        Self {
            live: signal(s.clone()),
            roster: signal(roster_frame(s)),
            bindings: signal(bindings(s)),
            routing: signal(s.model_routing.clone()),
            catalog: signal(s.runtime_catalog.clone()),
            directory: signal(s.runtime_directory.clone()),
            error: signal(s.command_error.clone()),
        }
    }
    pub fn binding(ws: String, initial: Option<RuntimeBinding>) -> Memo<Option<RuntimeBinding>> {
        let fields = use_context::<Self>();
        computed(move || {
            fields
                .and_then(|f| f.bindings.with(|b| b.get(&ws).cloned()))
                .unwrap_or_else(|| initial.clone())
        })
    }
    pub fn badge(bot: &crate::rpc::BotListItem) -> Memo<(Option<String>, Option<String>)> {
        let binding = Self::binding(bot.workspace_id.clone(), bot.active_runtime_binding.clone());
        let initial = bot.clone();
        computed(move || {
            let mut current = initial.clone();
            current.active_runtime_binding = binding.get();
            let (kind, manifest) = current.effective_runtime();
            (kind.map(str::to_owned), manifest.map(str::to_owned))
        })
    }
    pub fn publish(self, frame: Signal<RuntimeSnapshot>, latest: RuntimeSnapshot) {
        self.roster.set(roster_frame(&latest));
        let mut next = latest.clone();
        self.bindings.set(bindings(&next));
        self.routing.set(next.model_routing.clone());
        self.catalog.set(next.runtime_catalog.clone());
        self.directory.set(next.runtime_directory.clone());
        self.error.set(next.command_error.clone());
        // Compare with the last layout using its choice values. Keep all other
        // fields in the comparison so unrelated changes still propagate.
        let unchanged = frame.with_untracked(|old| {
            if old.bots.len() != next.bots.len()
                || old.conversations.len() != next.conversations.len()
                || !old.model_routing.roles.iter().map(|r| &r.role_id).eq(next
                    .model_routing
                    .roles
                    .iter()
                    .map(|r| &r.role_id))
            {
                return false;
            }
            // Conversation content, receipt probes and roster activity are not layout.
            next.checkout_reply.clone_from(&old.checkout_reply);
            next.fenced_checkouts.clone_from(&old.fenced_checkouts);
            next.model_feedback.clone_from(&old.model_feedback);
            next.installation.clone_from(&old.installation);
            next.install_log.clone_from(&old.install_log);
            next.host_status.clone_from(&old.host_status);
            next.checked_turns.clone_from(&old.checked_turns);
            next.recovering.clone_from(&old.recovering);
            next.host_error.clone_from(&old.host_error);
            next.resync_count = old.resync_count;
            next.projections.clone_from(&old.projections);
            next.last_notification.clone_from(&old.last_notification);
            for (bot, previous) in next.bots.iter_mut().zip(&old.bots) {
                if bot.workspace_id == previous.workspace_id {
                    bot.state.clone_from(&previous.state);
                    bot.preview.clone_from(&previous.preview);
                    bot.last_preview_card
                        .clone_from(&previous.last_preview_card);
                    bot.last_active_at.clone_from(&previous.last_active_at);
                    bot.active_sessions.clone_from(&previous.active_sessions);
                    bot.active_session_total = previous.active_session_total;
                    bot.history_session_total = previous.history_session_total;
                }
                bot.active_runtime_binding
                    .clone_from(&previous.active_runtime_binding);
            }
            for (id, c) in &mut next.conversations {
                if let Some(previous) = old.conversations.get(id) {
                    if c.messages.is_empty() != previous.messages.is_empty() {
                        return false;
                    }
                    c.messages.clone_from(&previous.messages);
                    c.live_turn.clone_from(&previous.live_turn);
                    c.delivery_blocker.clone_from(&previous.delivery_blocker);
                    c.delivery.clone_from(&previous.delivery);
                    c.source_version.clone_from(&previous.source_version);
                    c.delta_cursor.clone_from(&previous.delta_cursor);
                    c.next_before.clone_from(&previous.next_before);
                    c.has_older = previous.has_older;
                    c.active_runtime.clone_from(&previous.active_runtime);
                }
            }
            next.model_routing.clone_from(&old.model_routing);
            next.command_error.clone_from(&old.command_error);
            // Quota consumers subscribe to live data; no shell layout or scroll reset.
            next.usage_state.clone_from(&old.usage_state);
            next.runtime_catalog.clone_from(&old.runtime_catalog);
            next.runtime_directory.clone_from(&old.runtime_directory);
            old == &next
        });
        if !unchanged {
            frame.set(latest.clone());
        }
        self.live.set(latest);
    }
}

#[test]
fn sidebar_uses_activity_and_background_projection_without_recoloring_idle_sessions() {
    use super::theme::StatusTone::*;
    use crate::{
        rpc::BotActivityNotification,
        state::{apply_wave1_verification_fixture, merge_bot_activity},
    };
    let mut s = RuntimeSnapshot::default();
    apply_wave1_verification_fixture(&mut s);
    let ws = s.bots[1].workspace_id.clone();
    s.bots[1].state = Default::default();
    let bot = &roster_frame(&s).bots[1];
    assert_eq!(bot.status_tone(), Running);
    assert_eq!(bot.active_sessions[0].status_tone(), Warning);
    assert_eq!(bot.active_sessions[1].status_tone(), Running);
    let sessions = std::mem::take(&mut s.bots[1].active_sessions);
    s.pin_order = vec![s.bots[1].roster_key()];
    let p = s.projections.get_mut(&ws).unwrap();
    p.items.retain(|m| m.tone() == Warning);
    assert_eq!(roster_frame(&s).bots[1].status_tone(), Warning);
    s.projections.get_mut(&ws).unwrap().items.push(
        serde_json::from_value(
            serde_json::json!({"matterId":"working","presentation":{"phase":"running"}}),
        )
        .unwrap(),
    );
    assert_eq!(roster_frame(&s).bots[1].status_tone(), Running);
    s.pin_order.clear();
    assert_eq!(roster_frame(&s).bots[1].status_tone(), Running);
    s.bots[1].active_sessions = sessions;
    s.projections.clear();
    s.bots[1].active_sessions.truncate(1);
    s.bots[1].active_sessions[0].needs_you = 0;
    for (status, tone) in [
        ("queued", Idle),
        ("blocked", Error),
        ("failed", Error),
        ("working", Running),
        ("not_started", Idle),
    ] {
        s.bots[1].active_sessions[0].status = status.into();
        assert_eq!(roster_frame(&s).bots[1].status_tone(), tone);
    }
    merge_bot_activity(
        &mut s,
        BotActivityNotification::from_params(
            &serde_json::json!({"workspaceId":ws,"turnId":"live","phase":"thinking","revision":1}),
        )
        .unwrap(),
    );
    assert_eq!(roster_frame(&s).bots[1].status_tone(), Running);
}

#[test]
fn r21_roster_and_work_panel_share_active_membership() {
    use super::theme::StatusTone;
    use crate::{rpc::BotListSession, state::apply_wave1_verification_fixture};
    let mut s = RuntimeSnapshot::default();
    apply_wave1_verification_fixture(&mut s);
    let bot = &mut s.bots[1];
    let ws = bot.workspace_id.clone();
    bot.active_sessions = ["stopped", "cancelled", "paused", "abandoned", "idle"]
        .into_iter()
        .map(|status| BotListSession {
            status: status.into(),
            title: status.into(),
            needs_you: 1,
            ..Default::default()
        })
        .collect();
    bot.active_session_total = 5;
    for (phase, count, tone) in [
        ("done", 0, StatusTone::Idle),
        ("running", 1, StatusTone::Running),
        ("cancelled", 0, StatusTone::Idle),
    ] {
        let p = s.projections.get_mut(&ws).unwrap();
        p.items=vec![serde_json::from_value(serde_json::json!({"matterId":"fresh","title":"Fresh","presentation":{"phase":phase}})).unwrap()];
        assert_eq!(p.active_items().len(), count);
        let row = &roster_frame(&s).bots[1];
        assert_eq!(row.active_sessions.len(), count);
        assert_eq!(row.active_subtask_count(), count);
        assert_eq!(row.state.needs_you, 0);
        assert_eq!(row.status_tone(), tone);
        if count == 1 {
            assert_eq!(row.active_sessions[0].matter_id.as_deref(), Some("fresh"));
        }
    }
}
