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
    pub subagents: Signal<HashMap<String, crate::state::subagent_roster::RosterState>>,
    pub roster: Signal<RuntimeSnapshot>,
    pub projections: Signal<crate::state::Shard<crate::rpc::ProjectionSnapshot>>,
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
            bot.active_sessions =
                projection
                    .active_items()
                    .into_iter()
                    .map(|item| {
                        let mut tone = item.tone();
                        let thread = s.conversations.get(&bot.workspace_id);
                        if item.presentation.as_ref().is_some_and(|p| {
                            p.phase == crate::rpc::MatterPresentationPhase::NeedsUser
                        }) && let Some(d) = s.matter_details.get(&item.matter_id)
                            && d.workspace_id == bot.workspace_id
                            && d.decision_syncing
                            && !d.other_human_gate
                            && thread.is_some_and(|t| t.pending.is_empty())
                            && let Some(g) = &d.last_answered_gate
                            && (d.decision_source["requestId"] == g.gate_id
                                && item.action_ids.is_empty()
                                || item.action_ids.len() == 1
                                    && projection.actions.iter().any(|a| {
                                        a["kind"] == "decision_gate"
                                            && a["actionId"] == item.action_ids[0]
                                            && a["subject"]["gateId"] == g.gate_id
                                            && a["version"] == d.decision_source["version"]
                                    }))
                        {
                            tone = StatusTone::Idle;
                        }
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
            subagents: signal(s.subagent_rosters.clone()),
            roster: signal(roster_frame(s)),
            projections: signal(s.projections.clone()),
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
        let next_roster = roster_frame(&latest);
        if self.roster.with_untracked(|old| old != &next_roster) {
            self.roster.set(next_roster);
        }
        if self
            .projections
            .with_untracked(|old| old != &latest.projections)
        {
            self.projections.set(latest.projections.clone());
        }
        let next_bindings = bindings(&latest);
        if self.bindings.with_untracked(|old| old != &next_bindings) {
            self.bindings.set(next_bindings);
        }
        if self
            .routing
            .with_untracked(|old| old != &latest.model_routing)
        {
            self.routing.set(latest.model_routing.clone());
        }
        if self
            .catalog
            .with_untracked(|old| old != &latest.runtime_catalog)
        {
            self.catalog.set(latest.runtime_catalog.clone());
        }
        if self
            .directory
            .with_untracked(|old| old != &latest.runtime_directory)
        {
            self.directory.set(latest.runtime_directory.clone());
        }
        if self
            .error
            .with_untracked(|old| old != &latest.command_error)
        {
            self.error.set(latest.command_error.clone());
        }
        let unchanged = frame.with_untracked(|old| same_layout(old, &latest));
        if !unchanged {
            frame.set(latest.clone());
        }
        if self
            .subagents
            .with_untracked(|old| old != &latest.subagent_rosters)
        {
            self.subagents.set(latest.subagent_rosters.clone());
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

// Compare borrowed layout inputs. Live transcript, status and choice fields
// have separate signals and never need to be copied into a comparison frame.
fn same_layout(a: &RuntimeSnapshot, b: &RuntimeSnapshot) -> bool {
    a.bots.len() == b.bots.len()
        && a.bots.iter().zip(&b.bots).all(|(x, y)| {
            x.workspace_id == y.workspace_id
                && x.bot_id == y.bot_id
                && x.logical_conversation_id == y.logical_conversation_id
                && x.path == y.path
                && x.name == y.name
                && x.profile == y.profile
        })
        && a.conversations.len() == b.conversations.len()
        && a.conversations.iter().all(|(id, x)| {
            b.conversations.get(id).is_some_and(|y| {
                x.messages.is_empty() == y.messages.is_empty()
                    && x.pending == y.pending
                    && x.logical_conversation_id == y.logical_conversation_id
                    && x.needs_you_banner == y.needs_you_banner
                    && x.decisions == y.decisions
                    && x.loaded == y.loaded
                    && x.draft_quote == y.draft_quote
                    && x.draft_attachments == y.draft_attachments
            })
        })
        && a.model_routing.roles.iter().map(|r| &r.role_id).eq(b
            .model_routing
            .roles
            .iter()
            .map(|r| &r.role_id))
        && a.draft_epoch == b.draft_epoch
        && a.connection_label == b.connection_label
        && a.connected == b.connected
        && a.reconnecting == b.reconnecting
        && a.generation == b.generation
        && a.server_version == b.server_version
        && a.daemon_pid == b.daemon_pid
        && a.locale == b.locale
        && a.locale_revision == b.locale_revision
        && a.pending_locale == b.pending_locale
        && a.groups == b.groups
        && a.workspaces == b.workspaces
        && a.workspace_count == b.workspace_count
        && a.global_pinned == b.global_pinned
        && a.pin_order == b.pin_order
        && a.column_widths == b.column_widths
        && a.group_threads == b.group_threads
        && a.access_revisions == b.access_revisions
        && a.access_policies == b.access_policies
        && a.git_overviews == b.git_overviews
        && a.input_predictions == b.input_predictions
        && a.custom_avatars == b.custom_avatars
        && a.matter_details == b.matter_details
        && a.workbench_workspaces == b.workbench_workspaces
        && a.resource_windows == b.resource_windows
        && a.settings_state == b.settings_state
        && a.appearance_seq == b.appearance_seq
        && a.probing_instance == b.probing_instance
        && a.providers == b.providers
        && a.oauth_session == b.oauth_session
        && a.security_state == b.security_state
        && a.remote_access == b.remote_access
        && a.update_center == b.update_center
        && a.updater_state == b.updater_state
        && a.os_permissions == b.os_permissions
        && a.bot_memories == b.bot_memories
        && a.automations == b.automations
        && a.capabilities == b.capabilities
        && a.chat_error == b.chat_error
        && a.profile_results == b.profile_results
        && a.automation_created == b.automation_created
        && a.automation_accepted == b.automation_accepted
        && a.settings_saved == b.settings_saved
        && a.last_error == b.last_error
        && a.ready == b.ready
}
#[test]
fn layout_separates_live_usage_from_connection_recovery() {
    let a = RuntimeSnapshot::default();
    let mut b = a.clone();
    b.usage_state.total_calls += 1;
    assert!(same_layout(&a, &b));
    b.generation += 1;
    assert!(!same_layout(&a, &b));
}

#[test]
fn r41_streaming_message_delta_does_not_change_roster_bindings_or_projections() {
    use crate::state::apply_wave1_verification_fixture;
    let mut s1 = RuntimeSnapshot::default();
    apply_wave1_verification_fixture(&mut s1);
    let ws = s1.bots[0].workspace_id.clone();
    let mut s2 = s1.clone();
    let conv = s2.conversations.entry(ws).or_default();
    conv.messages.push(crate::rpc::ConversationMessage {
        id: "stream-delta-1".into(),
        role: crate::rpc::ConversationRole::Assistant,
        content: "streaming token delta ...".into(),
        streaming: true,
        ..Default::default()
    });
    // Mark first message already streaming so foreground flag doesn't flip:
    let conv1 = s1
        .conversations
        .entry(s1.bots[0].workspace_id.clone())
        .or_default();
    conv1.messages.push(crate::rpc::ConversationMessage {
        id: "stream-delta-1".into(),
        role: crate::rpc::ConversationRole::Assistant,
        content: "streaming ".into(),
        streaming: true,
        ..Default::default()
    });
    assert_eq!(roster_frame(&s1), roster_frame(&s2));
    assert_eq!(bindings(&s1), bindings(&s2));
    assert_eq!(s1.projections, s2.projections);
}

#[test]
fn r42_needs_you_and_running_coexist_across_work_panel_roster_and_tray() {
    use crate::rpc::{
        BotListItem, MatterPresentationPhase, MatterPresentationTone, MatterPresentationV1,
        MatterProjectionItem, ProjectionSnapshot,
    };
    use crate::ui::theme::StatusTone;
    let mut snap = RuntimeSnapshot::default();
    let ws = "ws-dapi".to_owned();
    snap.locale = "zh".into();
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        name: Some("大皮".into()),
        ..Default::default()
    });
    let mut proj = ProjectionSnapshot::default();
    proj.items.push(MatterProjectionItem {
        matter_id: "m-71".into(),
        number: Some(71),
        title: "排查变更对比".into(),
        presentation: Some(MatterPresentationV1 {
            phase: MatterPresentationPhase::NeedsUser,
            tone: MatterPresentationTone::Warn,
            badge_label: crate::rpc::LocalizedText {
                zh: "需要你".into(),
                en: "Needs you".into(),
            },
            ..Default::default()
        }),
        ..Default::default()
    });
    proj.items.push(MatterProjectionItem {
        matter_id: "m-73".into(),
        number: Some(73),
        title: "持续跟进修复".into(),
        presentation: Some(MatterPresentationV1 {
            phase: MatterPresentationPhase::Running,
            tone: MatterPresentationTone::Active,
            badge_label: crate::rpc::LocalizedText {
                zh: "执行中".into(),
                en: "Running".into(),
            },
            ..Default::default()
        }),
        ..Default::default()
    });
    snap.projections.insert(ws.clone(), proj);

    let active = snap.projections.get(&ws).unwrap().active_items();
    assert_eq!(active.len(), 2);
    assert!(active.iter().any(|m| m.matter_id == "m-71"));
    assert!(active.iter().any(|m| m.matter_id == "m-73"));

    let roster = roster_frame(&snap);
    let bot = &roster.bots[0];
    assert_eq!(bot.state.needs_you, 1);
    assert_eq!(bot.state.running, 1);
    assert_eq!(bot.active_sessions.len(), 2);
    assert!(
        bot.active_sessions
            .iter()
            .any(|s| s.matter_id.as_deref() == Some("m-71")
                && s.status_tone() == StatusTone::Warning)
    );
    assert!(
        bot.active_sessions
            .iter()
            .any(|s| s.matter_id.as_deref() == Some("m-73")
                && s.status_tone() == StatusTone::Running)
    );

    let tray = crate::ui::tray::project_tray_snapshot(&roster);
    assert_eq!(tray.needs_you_count, 1);
    assert_eq!(tray.needs_you.len(), 1);
}
