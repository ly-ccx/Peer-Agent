//! The editor, transcript and routing scroll owner have a longer lifetime than
//! the current choice. Publish the changing fields independently of their layout.
#![forbid(unsafe_code)]
#[cfg(test)]
use crate::rpc::types::BotPresentation;
use crate::{
    rpc::{
        BotListItem, ConversationCard, ConversationMessage, DecisionGateCardModel,
        MatterDetailSnapshot, MatterProjectionItem, ModelRoutingState, ProjectionSnapshot,
        RuntimeBinding, RuntimeCatalogState, RuntimeDirectoryState,
    },
    state::{ConversationThreadState, RuntimeSnapshot},
};
use nsh_core::prelude::*;
use std::collections::HashMap;

pub(crate) static FIRST_READY_PUBLISHED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub(crate) static FRAME_REMOUNT_COUNT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
pub(crate) static SHELL_FRAME_MOUNT_COUNT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct MountProbe {
    pub glass_mounts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub shell_mounts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub prefix_block_mounts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub trace_row_mounts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub center_scroll_mounts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub composer_mounts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub context_ring_mounts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub context_popover_mounts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub runtime_capsule_mounts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub picker_popover_mounts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[derive(Clone, Copy)]
pub(super) struct RuntimeFields {
    owner: Owner,
    pub live: Signal<RuntimeSnapshot>,
    pub subagents: Signal<HashMap<String, crate::state::subagent_roster::RosterState>>,
    pub roster: Signal<RuntimeSnapshot>,
    pub projections: Signal<crate::state::Shard<ProjectionSnapshot>>,
    bindings: Signal<HashMap<String, Option<RuntimeBinding>>>,
    pub routing: Signal<ModelRoutingState>,
    pub catalog: Signal<RuntimeCatalogState>,
    pub directory: Signal<RuntimeDirectoryState>,
    pub error: Signal<Option<String>>,
    pub last_error: Signal<Option<String>>,
    pub column_widths: Signal<Option<[u16; 2]>>,
    matter_details: Stored<HashMap<String, Signal<Option<MatterDetailSnapshot>>>>,
    matter_detail_errors: Stored<HashMap<String, Signal<Option<String>>>>,
    matter_elapsed: Stored<HashMap<String, Signal<String>>>,
    bot_active_workers:
        Stored<HashMap<String, Signal<Vec<peer_contract::common::ActiveWorkerRow>>>>,
    worker_elapsed: Stored<HashMap<String, Signal<String>>>,
    matter_by_id: Stored<HashMap<String, Signal<Option<MatterProjectionItem>>>>,
    bot_rows_by_ws: Stored<HashMap<String, Signal<Option<BotListItem>>>>,
    decision_by_gate: Stored<HashMap<String, Signal<Option<DecisionGateCardModel>>>>,
    active_thread_tail: Stored<HashMap<String, Signal<Option<ConversationMessage>>>>,
    streaming_tail: Stored<HashMap<String, Signal<String>>>,
    ws_projections: Stored<HashMap<String, Signal<Option<ProjectionSnapshot>>>>,
    ws_conversations: Stored<HashMap<String, Signal<Option<ConversationThreadState>>>>,
    workbench_workspaces:
        Stored<HashMap<String, Signal<Option<crate::rpc::WorkbenchWorkspaceState>>>>,
}

fn owned_signal<T: PartialEq + 'static>(owner: Owner, value: T) -> Signal<T> {
    if owner.is_live() {
        owner.run(|| signal(value))
    } else {
        signal(value)
    }
}

fn projection_structure_eq(a: &ProjectionSnapshot, b: &ProjectionSnapshot) -> bool {
    a.generation == b.generation
        && a.archived_total == b.archived_total
        && a.actions == b.actions
        && a.attempts == b.attempts
        && a.items.len() == b.items.len()
        && a.items.iter().zip(&b.items).all(|(x, y)| {
            x.matter_id == y.matter_id
                && x.number == y.number
                && x.title == y.title
                && x.display == y.display
                && x.action_ids == y.action_ids
                && x.result_id == y.result_id
                && x.archived == y.archived
                && match (&x.presentation, &y.presentation) {
                    (Some(px), Some(py)) => {
                        px.phase == py.phase
                            && px.tone == py.tone
                            && px.badge_label == py.badge_label
                            && px.detail_line == py.detail_line
                    }
                    (None, None) => true,
                    _ => false,
                }
        })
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
// Keep transcript data, live sub-worker lists, and ticking elapsed labels out of
// the sidebar layout dependency graph (Item #735).
pub(super) fn format_elapsed_sec(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        let m = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            format!("{m}m")
        } else {
            format!("{m}m{rem:02}s")
        }
    } else {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

pub(super) fn active_worker_route_key(
    ws_id: &str,
    w: &peer_contract::common::ActiveWorkerRow,
) -> String {
    crate::rpc::matter::worker_route_key(ws_id, &w.session_id, w.follow_up_epoch, &w.run_id)
}

pub(super) fn roster_frame(s: &RuntimeSnapshot) -> RuntimeSnapshot {
    let mut bots = s.bots.clone();
    for bot in &mut bots {
        use crate::rpc::types::MatterWorkGroup;
        let foreground = s.conversations.get(&bot.workspace_id).is_some_and(|c| {
            c.has_preparing_attempt
                || c.live_turn.as_ref().is_some_and(|t| !t.finished)
                || c.messages.iter().any(|m| {
                    m.streaming || m.delivery_state == crate::rpc::DeliveryReceiptState::Responding
                })
        });
        let live_worker_count = bot.active_workers.len() as u32;
        if let Some(projection) = s.projections.get(&bot.workspace_id) {
            // Never copy Matter items into `bot.active_sessions` (Item #735).
            // The left sidebar renders ONLY live sub-workers from `bot_active_workers`.
            let mut running = 0u32;
            let mut needs_you = 0u32;
            for item in &projection.items {
                let thread = s.conversations.get(&bot.workspace_id);
                if item.presentation.as_ref().is_some_and(|p| {
                    p.phase == crate::rpc::MatterPresentationPhase::NeedsUser
                }) && let Some(d) = s.matter_details.get(&item.matter_id)
                    && d.workspace_id == bot.workspace_id
                    && d.decision_syncing
                    && !d.other_human_gate
                    && thread.is_some_and(|t| t.pending.is_empty())
                    && let Some(g) = &d.last_answered_gate
                    && (d.decision_source.request_id.as_deref() == Some(g.gate_id.as_str())
                        && item.action_ids.is_empty()
                        || item.action_ids.len() == 1
                            && projection.actions.iter().any(|a| {
                                a.kind == "decision_gate"
                                    && a.action_id == item.action_ids[0]
                                    && matches!(&a.subject, peer_contract::projection::ActionSubject::Gate { gate_id } if gate_id == &g.gate_id)
                                    && d.decision_source.version == Some(a.version)
                            }))
                {
                    continue;
                }
                match item.work_group() {
                    MatterWorkGroup::Active => running = running.saturating_add(1),
                    MatterWorkGroup::NeedsYou => needs_you = needs_you.saturating_add(1),
                    _ => {}
                }
            }
            bot.state.running = running.max(live_worker_count);
            bot.state.needs_you = needs_you;
            bot.state.phase = None;
            if projection.attempts.iter().any(|a| {
                a.state == peer_contract::projection::AttemptState::EffectUnknown
                    && a.superseded_by_attempt_id.is_none()
            }) {
                bot.state.needs_you = bot.state.needs_you.max(1);
            }
        } else {
            // During bootstrap retain only live worker indicators; never leak historical sessions.
            let mut has_error = false;
            let mut has_warn = false;
            for r in &bot.active_sessions {
                match r.status.as_str() {
                    "blocked" | "failed" => has_error = true,
                    "waiting_user" | "needs_you" | "needs_user" => has_warn = true,
                    _ => {}
                }
            }
            bot.state.running = live_worker_count;
            bot.state.needs_you = u32::from(has_warn);
            bot.state.phase = has_error.then(|| "blocked".into());
        }
        // Only running/attention summaries are replaced by the live projection.
        if !bot.history_unavailable() {
            bot.state.agent_status = None;
        }
        bot.active_sessions.clear();
        bot.active_session_total = live_worker_count;
        // Strip ticking `elapsed_sec` from roster_frame's worker rows: the leaf
        // `worker_elapsed` signal owns 1s timer ticks so `fields.roster` never
        // rebuilds the left sidebar every second (r45f Fix 15).
        for w in &mut bot.active_workers {
            w.elapsed_sec = 0;
        }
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
fn collect_decision_gates(s: &RuntimeSnapshot) -> HashMap<String, DecisionGateCardModel> {
    let mut gates = HashMap::new();
    for conv in s.conversations.values() {
        for g in &conv.decisions {
            if !g.gate_id.is_empty() {
                gates.insert(g.gate_id.clone(), g.clone());
            }
        }
        for msg in &conv.messages {
            for card in &msg.cards {
                if let ConversationCard::DecisionGate(g) = card
                    && !g.gate_id.is_empty()
                {
                    gates.insert(g.gate_id.clone(), g.clone());
                }
            }
        }
    }
    gates
}

fn thread_tail_message(c: &ConversationThreadState) -> Option<&ConversationMessage> {
    c.messages.last()
}

fn thread_streaming_text(c: &ConversationThreadState) -> String {
    c.messages
        .last()
        .filter(|m| m.streaming)
        .map(|m| m.content.clone())
        .or_else(|| c.live_turn.as_ref().map(|t| t.reply_text.clone()))
        .unwrap_or_default()
}

impl RuntimeFields {
    pub fn new(s: &RuntimeSnapshot) -> Self {
        let owner = Owner::current();
        let next_roster = roster_frame(s);
        let mut detail_map = HashMap::new();
        for (mid, d) in s.matter_details.iter() {
            detail_map.insert(mid.clone(), owned_signal(owner, Some(d.clone())));
        }
        let mut detail_err_map = HashMap::new();
        for (mid, err) in &s.matter_detail_errors {
            detail_err_map.insert(mid.clone(), owned_signal(owner, Some(err.clone())));
        }
        let mut elapsed_map = HashMap::new();
        let mut matter_map = HashMap::new();
        let mut proj_map = HashMap::new();
        for (ws, p) in s.projections.iter() {
            proj_map.insert(ws.clone(), owned_signal(owner, Some(p.clone())));
            for item in &p.items {
                elapsed_map.insert(
                    item.matter_id.clone(),
                    owned_signal(owner, item.formatted_duration()),
                );
                matter_map.insert(
                    item.matter_id.clone(),
                    owned_signal(owner, Some(item.clone())),
                );
            }
        }
        let mut bot_map = HashMap::new();
        let mut active_workers_map = HashMap::new();
        let mut worker_elapsed_map = HashMap::new();
        for bot in &next_roster.bots {
            bot_map.insert(
                bot.workspace_id.clone(),
                owned_signal(owner, Some(bot.clone())),
            );
            active_workers_map.insert(
                bot.workspace_id.clone(),
                owned_signal(owner, bot.active_workers.clone()),
            );
            for w in &bot.active_workers {
                let rk = active_worker_route_key(&bot.workspace_id, w);
                worker_elapsed_map
                    .insert(rk, owned_signal(owner, format_elapsed_sec(w.elapsed_sec)));
            }
        }
        let mut gate_map = HashMap::new();
        for (gid, gate) in collect_decision_gates(s) {
            gate_map.insert(gid, owned_signal(owner, Some(gate)));
        }
        let mut conv_map = HashMap::new();
        let mut tail_map = HashMap::new();
        let mut stream_map = HashMap::new();
        for (ws, c) in s.conversations.iter() {
            tail_map.insert(
                ws.clone(),
                owned_signal(owner, thread_tail_message(c).cloned()),
            );
            stream_map.insert(ws.clone(), owned_signal(owner, thread_streaming_text(c)));
            conv_map.insert(ws.clone(), owned_signal(owner, Some(c.clone())));
        }
        let mut workbench_map = HashMap::new();
        for (ws, wb) in s.workbench_workspaces.iter() {
            workbench_map.insert(ws.clone(), owned_signal(owner, Some(wb.clone())));
        }
        Self {
            owner,
            live: owned_signal(owner, s.clone()),
            subagents: owned_signal(owner, s.subagent_rosters.clone()),
            roster: owned_signal(owner, next_roster),
            projections: owned_signal(owner, s.projections.clone()),
            bindings: owned_signal(owner, bindings(s)),
            routing: owned_signal(owner, s.model_routing.clone()),
            catalog: owned_signal(owner, s.runtime_catalog.clone()),
            directory: owned_signal(owner, s.runtime_directory.clone()),
            error: owned_signal(owner, s.command_error.clone()),
            last_error: owned_signal(owner, s.last_error.clone()),
            column_widths: owned_signal(owner, s.column_widths),
            matter_details: stored(detail_map),
            matter_detail_errors: stored(detail_err_map),
            matter_elapsed: stored(elapsed_map),
            bot_active_workers: stored(active_workers_map),
            worker_elapsed: stored(worker_elapsed_map),
            matter_by_id: stored(matter_map),
            bot_rows_by_ws: stored(bot_map),
            decision_by_gate: stored(gate_map),
            active_thread_tail: stored(tail_map),
            streaming_tail: stored(stream_map),
            ws_projections: stored(proj_map),
            ws_conversations: stored(conv_map),
            workbench_workspaces: stored(workbench_map),
        }
    }
    pub fn matter_detail(self, matter_id: &str) -> Signal<Option<MatterDetailSnapshot>> {
        let owner = self.owner;
        self.matter_details.with(|map| {
            *map.entry(matter_id.to_owned()).or_insert_with(|| {
                let init = self
                    .live
                    .with_untracked(|s| s.matter_details.get(matter_id).cloned());
                owned_signal(owner, init)
            })
        })
    }
    pub fn matter_detail_error(self, matter_id: &str) -> Signal<Option<String>> {
        let owner = self.owner;
        self.matter_detail_errors.with(|map| {
            *map.entry(matter_id.to_owned()).or_insert_with(|| {
                let init = self
                    .live
                    .with_untracked(|s| s.matter_detail_errors.get(matter_id).cloned());
                owned_signal(owner, init)
            })
        })
    }
    pub fn bot_active_workers(
        self,
        ws_id: &str,
    ) -> Signal<Vec<peer_contract::common::ActiveWorkerRow>> {
        let owner = self.owner;
        self.bot_active_workers.with(|map| {
            *map.entry(ws_id.to_owned()).or_insert_with(|| {
                let init = self.roster.with_untracked(|s| {
                    s.bots
                        .iter()
                        .find(|b| b.workspace_id == ws_id)
                        .map(|b| b.active_workers.clone())
                        .unwrap_or_default()
                });
                owned_signal(owner, init)
            })
        })
    }
    pub fn worker_elapsed(self, route_key: &str, initial_sec: u64) -> Signal<String> {
        let owner = self.owner;
        self.worker_elapsed.with(|map| {
            *map.entry(route_key.to_owned())
                .or_insert_with(|| owned_signal(owner, format_elapsed_sec(initial_sec)))
        })
    }
    #[cfg(test)]
    pub fn matter_item(self, matter_id: &str) -> Signal<Option<MatterProjectionItem>> {
        let owner = self.owner;
        self.matter_by_id.with(|map| {
            *map.entry(matter_id.to_owned()).or_insert_with(|| {
                let init = self.live.with_untracked(|s| {
                    s.projections
                        .values()
                        .flat_map(|p| p.items.iter())
                        .find(|m| m.matter_id == matter_id)
                        .cloned()
                });
                owned_signal(owner, init)
            })
        })
    }
    #[cfg(test)]
    pub fn bot_row(self, ws_id: &str) -> Signal<Option<BotListItem>> {
        let owner = self.owner;
        self.bot_rows_by_ws.with(|map| {
            *map.entry(ws_id.to_owned()).or_insert_with(|| {
                let init = self
                    .roster
                    .with_untracked(|s| s.bots.iter().find(|b| b.workspace_id == ws_id).cloned());
                owned_signal(owner, init)
            })
        })
    }
    #[cfg(test)]
    pub fn decision_gate(self, gate_id: &str) -> Signal<Option<DecisionGateCardModel>> {
        let owner = self.owner;
        self.decision_by_gate.with(|map| {
            *map.entry(gate_id.to_owned()).or_insert_with(|| {
                let init = self
                    .live
                    .with_untracked(|s| collect_decision_gates(s).remove(gate_id));
                owned_signal(owner, init)
            })
        })
    }
    #[cfg(test)]
    pub fn active_thread_tail(self, ws_id: &str) -> Signal<Option<ConversationMessage>> {
        let owner = self.owner;
        self.active_thread_tail.with(|map| {
            *map.entry(ws_id.to_owned()).or_insert_with(|| {
                let init = self.live.with_untracked(|s| {
                    s.conversations
                        .get(ws_id)
                        .and_then(thread_tail_message)
                        .cloned()
                });
                owned_signal(owner, init)
            })
        })
    }
    #[cfg(test)]
    pub fn streaming_tail(self, ws_id: &str) -> Signal<String> {
        let owner = self.owner;
        self.streaming_tail.with(|map| {
            *map.entry(ws_id.to_owned()).or_insert_with(|| {
                let init = self.live.with_untracked(|s| {
                    s.conversations
                        .get(ws_id)
                        .map(thread_streaming_text)
                        .unwrap_or_default()
                });
                owned_signal(owner, init)
            })
        })
    }
    /// O(1) incremental streaming-delta fast path: updates only the target workspace's
    /// `streaming_tail` (and optional `active_thread_tail`) without cloning `RuntimeSnapshot`
    /// or waking `live`, `roster`, `projections`, `frame`, or unrelated workspaces.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn publish_streaming_tail(
        self,
        ws_id: &str,
        content: String,
        tail_msg: Option<ConversationMessage>,
    ) {
        let owner = self.owner;
        self.streaming_tail.with(|map| {
            if let Some(sig) = map.get(ws_id) {
                if sig.with_untracked(|old| old != &content) {
                    sig.set(content);
                }
            } else {
                map.insert(ws_id.to_owned(), owned_signal(owner, content));
            }
        });
        if let Some(msg) = tail_msg {
            self.active_thread_tail.with(|map| {
                if let Some(sig) = map.get(ws_id) {
                    if sig.with_untracked(|old| old.as_ref() != Some(&msg)) {
                        sig.set(Some(msg));
                    }
                } else {
                    map.insert(ws_id.to_owned(), owned_signal(owner, Some(msg)));
                }
            });
        }
    }
    /// O(1) incremental single-matter detail fast path: updates strictly `matter_details[matter_id]`
    /// without cloning `RuntimeSnapshot` or waking `live`, `roster`, `frame`, or sibling matters.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn publish_matter_detail(self, matter_id: &str, detail: MatterDetailSnapshot) {
        let owner = self.owner;
        self.matter_details.with(|map| {
            if let Some(sig) = map.get(matter_id) {
                if sig.with_untracked(|old| old.as_ref() != Some(&detail)) {
                    sig.set(Some(detail));
                }
            } else {
                map.insert(matter_id.to_owned(), owned_signal(owner, Some(detail)));
            }
        });
    }
    pub fn matter_elapsed(self, matter_id: &str) -> Signal<String> {
        let owner = self.owner;
        self.matter_elapsed.with(|map| {
            *map.entry(matter_id.to_owned()).or_insert_with(|| {
                let init = self.live.with_untracked(|s| {
                    s.projections
                        .values()
                        .flat_map(|p| p.items.iter())
                        .find(|m| m.matter_id == matter_id)
                        .map(|m| m.formatted_duration())
                        .unwrap_or_default()
                });
                owned_signal(owner, init)
            })
        })
    }
    pub fn projection(self, ws_id: &str) -> Signal<Option<ProjectionSnapshot>> {
        let owner = self.owner;
        self.ws_projections.with(|map| {
            *map.entry(ws_id.to_owned()).or_insert_with(|| {
                let init = self
                    .live
                    .with_untracked(|s| s.projections.get(ws_id).cloned());
                owned_signal(owner, init)
            })
        })
    }
    pub fn conversation(self, ws_id: &str) -> Signal<Option<ConversationThreadState>> {
        let owner = self.owner;
        self.ws_conversations.with(|map| {
            *map.entry(ws_id.to_owned()).or_insert_with(|| {
                let init = self
                    .live
                    .with_untracked(|s| s.conversations.get(ws_id).cloned());
                owned_signal(owner, init)
            })
        })
    }
    pub fn workbench_workspace(
        self,
        ws_id: &str,
    ) -> Signal<Option<crate::rpc::WorkbenchWorkspaceState>> {
        let owner = self.owner;
        self.workbench_workspaces.with(|map| {
            *map.entry(ws_id.to_owned()).or_insert_with(|| {
                let init = self
                    .live
                    .with_untracked(|s| s.workbench_workspaces.get(ws_id).cloned());
                owned_signal(owner, init)
            })
        })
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
        let owner = self.owner;
        // 1. Update leaf elapsed timers, per-bot active_workers & exact per-matter signals
        // without touching roster/projection layout structure or unrelated matters.
        // Strip ticking `elapsed_sec` from `bot_active_workers` so 1s timer ticks
        // ONLY update the leaf `worker_elapsed` text signal (r45f Fix 15).
        self.bot_active_workers.with(|map| {
            let mut present = std::collections::HashSet::new();
            for bot in &latest.bots {
                present.insert(bot.workspace_id.as_str());
                let structural: Vec<peer_contract::common::ActiveWorkerRow> = bot
                    .active_workers
                    .iter()
                    .map(|w| {
                        let mut row = w.clone();
                        row.elapsed_sec = 0;
                        row
                    })
                    .collect();
                if let Some(sig) = map.get(&bot.workspace_id) {
                    if sig.with_untracked(|old| old != &structural) {
                        sig.set(structural);
                    }
                } else {
                    map.insert(bot.workspace_id.clone(), owned_signal(owner, structural));
                }
            }
            for (ws, sig) in map.iter() {
                if !present.contains(ws.as_str()) && sig.with_untracked(|v| !v.is_empty()) {
                    sig.set(Vec::new());
                }
            }
        });
        self.worker_elapsed.with(|map| {
            for bot in &latest.bots {
                for w in &bot.active_workers {
                    let rk = active_worker_route_key(&bot.workspace_id, w);
                    let next = format_elapsed_sec(w.elapsed_sec);
                    if let Some(sig) = map.get(&rk) {
                        if sig.with_untracked(|old| old != &next) {
                            sig.set(next);
                        }
                    } else {
                        map.insert(rk, owned_signal(owner, next));
                    }
                }
            }
        });
        self.matter_elapsed.with(|map| {
            for p in latest.projections.values() {
                for item in &p.items {
                    let next = item.formatted_duration();
                    if let Some(sig) = map.get(&item.matter_id) {
                        if sig.with_untracked(|old| old != &next) {
                            sig.set(next);
                        }
                    } else {
                        map.insert(item.matter_id.clone(), owned_signal(owner, next));
                    }
                }
            }
        });
        self.matter_by_id.with(|map| {
            let mut present = std::collections::HashSet::new();
            for p in latest.projections.values() {
                for item in &p.items {
                    present.insert(item.matter_id.as_str());
                    if let Some(sig) = map.get(&item.matter_id) {
                        if sig.with_untracked(|old| old.as_ref() != Some(item)) {
                            sig.set(Some(item.clone()));
                        }
                    } else {
                        map.insert(
                            item.matter_id.clone(),
                            owned_signal(owner, Some(item.clone())),
                        );
                    }
                }
            }
            for (mid, sig) in map.iter() {
                if !present.contains(mid.as_str()) && sig.with_untracked(Option::is_some) {
                    sig.set(None);
                }
            }
        });
        // 2. Update only changed per-matter detail signals (never wakes unrelated matters).
        self.matter_details.with(|map| {
            for (mid, d) in latest.matter_details.iter() {
                if let Some(sig) = map.get(mid) {
                    if sig.with_untracked(|old| old.as_ref() != Some(d)) {
                        sig.set(Some(d.clone()));
                    }
                } else {
                    map.insert(mid.clone(), owned_signal(owner, Some(d.clone())));
                }
            }
            for (mid, sig) in map.iter() {
                if !latest.matter_details.contains_key(mid) && sig.with_untracked(Option::is_some) {
                    sig.set(None);
                }
            }
        });
        self.matter_detail_errors.with(|map| {
            for (mid, err) in &latest.matter_detail_errors {
                if let Some(sig) = map.get(mid) {
                    if sig.with_untracked(|old| old.as_deref() != Some(err.as_str())) {
                        sig.set(Some(err.clone()));
                    }
                } else {
                    map.insert(mid.clone(), owned_signal(owner, Some(err.clone())));
                }
            }
            for (mid, sig) in map.iter() {
                if !latest.matter_detail_errors.contains_key(mid)
                    && sig.with_untracked(Option::is_some)
                {
                    sig.set(None);
                }
            }
        });
        // 3. Update per-gate decision signals independently.
        let gates = collect_decision_gates(&latest);
        self.decision_by_gate.with(|map| {
            for (gid, g) in &gates {
                if let Some(sig) = map.get(gid) {
                    if sig.with_untracked(|old| old.as_ref() != Some(g)) {
                        sig.set(Some(g.clone()));
                    }
                } else {
                    map.insert(gid.clone(), owned_signal(owner, Some(g.clone())));
                }
            }
            for (gid, sig) in map.iter() {
                if !gates.contains_key(gid) && sig.with_untracked(Option::is_some) {
                    sig.set(None);
                }
            }
        });
        // 4. Update per-workspace projections only on real structural changes.
        let mut proj_struct_changed = false;
        self.ws_projections.with(|map| {
            for (ws, p) in latest.projections.iter() {
                if let Some(sig) = map.get(ws) {
                    let same = sig.with_untracked(|old| {
                        old.as_ref().is_some_and(|o| projection_structure_eq(o, p))
                    });
                    if !same {
                        sig.set(Some(p.clone()));
                        proj_struct_changed = true;
                    }
                } else {
                    map.insert(ws.clone(), owned_signal(owner, Some(p.clone())));
                    proj_struct_changed = true;
                }
            }
            for (ws, sig) in map.iter() {
                if !latest.projections.contains_key(ws) && sig.with_untracked(Option::is_some) {
                    sig.set(None);
                    proj_struct_changed = true;
                }
            }
        });
        // 5. Update per-workspace conversation, tail, and streaming delta slices independently.
        self.active_thread_tail.with(|map| {
            for (ws, c) in latest.conversations.iter() {
                let tail = thread_tail_message(c);
                if let Some(sig) = map.get(ws) {
                    if sig.with_untracked(|old| old.as_ref() != tail) {
                        sig.set(tail.cloned());
                    }
                } else {
                    map.insert(ws.clone(), owned_signal(owner, tail.cloned()));
                }
            }
            for (ws, sig) in map.iter() {
                if !latest.conversations.contains_key(ws) && sig.with_untracked(Option::is_some) {
                    sig.set(None);
                }
            }
        });
        self.streaming_tail.with(|map| {
            for (ws, c) in latest.conversations.iter() {
                let stream_txt = thread_streaming_text(c);
                if let Some(sig) = map.get(ws) {
                    if sig.with_untracked(|old| old != &stream_txt) {
                        sig.set(stream_txt);
                    }
                } else {
                    map.insert(ws.clone(), owned_signal(owner, stream_txt));
                }
            }
            for (ws, sig) in map.iter() {
                if !latest.conversations.contains_key(ws) && sig.with_untracked(|s| !s.is_empty()) {
                    sig.set(String::new());
                }
            }
        });
        self.ws_conversations.with(|map| {
            for (ws, c) in latest.conversations.iter() {
                if let Some(sig) = map.get(ws) {
                    if sig.with_untracked(|old| old.as_ref() != Some(c)) {
                        sig.set(Some(c.clone()));
                    }
                } else {
                    map.insert(ws.clone(), owned_signal(owner, Some(c.clone())));
                }
            }
            for (ws, sig) in map.iter() {
                if !latest.conversations.contains_key(ws) && sig.with_untracked(Option::is_some) {
                    sig.set(None);
                }
            }
        });
        self.workbench_workspaces.with(|map| {
            for (ws, wb) in latest.workbench_workspaces.iter() {
                if let Some(sig) = map.get(ws) {
                    if sig.with_untracked(|old| old.as_ref() != Some(wb)) {
                        sig.set(Some(wb.clone()));
                    }
                } else {
                    map.insert(ws.clone(), owned_signal(owner, Some(wb.clone())));
                }
            }
            for (ws, sig) in map.iter() {
                if !latest.workbench_workspaces.contains_key(ws)
                    && sig.with_untracked(Option::is_some)
                {
                    sig.set(None);
                }
            }
        });
        let next_roster = roster_frame(&latest);
        self.bot_rows_by_ws.with(|map| {
            let mut present = std::collections::HashSet::new();
            for bot in &next_roster.bots {
                present.insert(bot.workspace_id.as_str());
                if let Some(sig) = map.get(&bot.workspace_id) {
                    if sig.with_untracked(|old| old.as_ref() != Some(bot)) {
                        sig.set(Some(bot.clone()));
                    }
                } else {
                    map.insert(
                        bot.workspace_id.clone(),
                        owned_signal(owner, Some(bot.clone())),
                    );
                }
            }
            for (ws, sig) in map.iter() {
                if !present.contains(ws.as_str()) && sig.with_untracked(Option::is_some) {
                    sig.set(None);
                }
            }
        });
        if self.roster.with_untracked(|old| old != &next_roster) {
            self.roster.set(next_roster);
        }
        if proj_struct_changed
            || self
                .projections
                .with_untracked(|old| old.len() != latest.projections.len())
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
        if self
            .last_error
            .with_untracked(|old| old != &latest.last_error)
        {
            self.last_error.set(latest.last_error.clone());
        }
        if self.column_widths.get_untracked() != latest.column_widths {
            self.column_widths.set(latest.column_widths);
        }
        // Compare against the last published identity, even when promotion
        // from an unresolved roster row deliberately kept the editor mounted.
        let unchanged = self.live.with_untracked(|old| same_layout(old, &latest));
        if !unchanged {
            FRAME_REMOUNT_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            frame.set(latest.clone());
        }
        if latest.ready {
            FIRST_READY_PUBLISHED.store(true, std::sync::atomic::Ordering::Release);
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
    assert!(
        bot.active_sessions.is_empty(),
        "Item #735: Matter projections must never populate bot.active_sessions"
    );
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
        ("failed", Idle),
        ("working", Idle),
        ("not_started", Idle),
    ] {
        s.bots[1].active_sessions[0].status = status.into();
        let framed = roster_frame(&s);
        let actual = framed.bots[1].status_tone();
        if status == "failed" {
            assert_eq!(actual, Error);
        } else {
            assert_eq!(actual, tone);
        }
    }
    merge_bot_activity(
        &mut s,
        BotActivityNotification::from_params(&serde_json::json!({
            "workspaceId": ws,
            "status": "active",
            "activity": {
                "turnId": "live",
                "conversationId": "",
                "phase": "thinking",
                "revision": 1,
                "replyText": "",
                "replyTo": []
            }
        }))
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
        assert_eq!(row.active_sessions.len(), 0);
        assert_eq!(row.active_session_total, 0);
        assert_eq!(row.state.needs_you, 0);
        assert_eq!(row.status_tone(), tone);
    }
    // Live active_workers drives Bot running tone without changing top-level layout.
    let before = s.clone();
    s.bots[1]
        .active_workers
        .push(peer_contract::common::ActiveWorkerRow {
            run_id: "r-live-1".into(),
            session_id: "s-live-1".into(),
            title: "核查四引擎只读工具平权".into(),
            status: "running".into(),
            runtime_id: "codex".into(),
            ..Default::default()
        });
    assert!(
        same_layout(&before, &s),
        "active_workers changes must never remount frame"
    );
    let framed = roster_frame(&s);
    assert_eq!(framed.bots[1].state.running, 1);
    assert_eq!(framed.bots[1].active_session_total, 1);
}

// Compare only true top-level skeleton layout keys. Business data, transcripts,
// details, decisions, approvals, predictions, settings receipts and backoff text
// live on fine-grained signals and must never trigger a whole-window remount.
fn same_layout(a: &RuntimeSnapshot, b: &RuntimeSnapshot) -> bool {
    a.bots.len() == b.bots.len()
        && a.bots.iter().zip(&b.bots).all(|(x, y)| {
            x.workspace_id == y.workspace_id
                && x.bot_id == y.bot_id
                && crate::state::reads::registration(x) == crate::state::reads::registration(y)
                && (if !x.logical_conversation_id.is_empty() {
                    x.logical_conversation_id == y.logical_conversation_id
                } else {
                    a.conversations
                        .get(&x.workspace_id)
                        .map(|c| &c.logical_conversation_id)
                        .filter(|cid| !cid.is_empty())
                        .is_none_or(|cid| {
                            if y.logical_conversation_id.is_empty() {
                                b.conversations
                                    .get(&y.workspace_id)
                                    .is_some_and(|c| &c.logical_conversation_id == cid)
                            } else {
                                cid == &y.logical_conversation_id
                            }
                        })
                })
                && x.path == y.path
                && x.name == y.name
        })
        && a.groups.len() == b.groups.len()
        && a.groups.iter().zip(&b.groups).all(|(x, y)| {
            x.meta.id == y.meta.id
                && x.meta.title == y.meta.title
                && x.meta.coordinator_bot_id == y.meta.coordinator_bot_id
                && x.meta.member_bot_ids == y.meta.member_bot_ids
        })
        && a.model_routing.roles.iter().map(|r| &r.role_id).eq(b
            .model_routing
            .roles
            .iter()
            .map(|r| &r.role_id))
        && a.connected == b.connected
        && a.reconnecting == b.reconnecting
        && a.locale == b.locale
        && a.pending_locale == b.pending_locale
        && a.global_pinned == b.global_pinned
        && a.pin_order == b.pin_order
        && a.ready == b.ready
        && (a.ready && b.ready || a.last_error == b.last_error)
}
#[test]
fn layout_separates_live_usage_from_connection_recovery() {
    let a = RuntimeSnapshot::default();
    let mut b = a.clone();
    b.usage_state.total_calls += 1;
    b.generation += 1;
    assert!(same_layout(&a, &b));
    b.connected = !b.connected;
    assert!(!same_layout(&a, &b));
}

#[test]
fn r43_same_layout_ignores_all_non_skeleton_mutations() {
    let a = RuntimeSnapshot {
        ready: true,
        connected: true,
        ..Default::default()
    };
    let mut b = a.clone();
    b.matter_details.insert(
        "m-74".into(),
        crate::rpc::MatterDetailSnapshot {
            matter_id: "m-74".into(),
            revision: 9,
            ..Default::default()
        },
    );
    b.input_predictions.insert("ws".into(), Default::default());
    b.git_overviews.insert("ws".into(), Default::default());
    b.access_revisions.insert("ws".into(), 42);
    b.access_policies.insert("ws".into(), Default::default());
    b.group_threads.insert("g1".into(), Default::default());
    b.workbench_workspaces
        .insert("ws".into(), Default::default());
    b.probing_instance = Some("inst-1".into());
    b.providers.push(Default::default());
    b.oauth_session = Some(crate::rpc::OAuthSessionState {
        domain: "provider".into(),
        session_id: "oauth-1".into(),
        flow: "pkce".into(),
        provider_or_server_id: "openai".into(),
        authorization_url: "https://example.invalid".into(),
        user_code: None,
        expires_at: None,
        status: crate::rpc::OAuthSessionPhase::AwaitingAuthorization,
        message: None,
    });
    b.security_state.computer_use_enabled = !b.security_state.computer_use_enabled;
    b.remote_access.routes_ready = 3;
    b.update_center.phase = "checking".into();
    b.updater_state.available_version = Some("9.9.9".into());
    b.os_permissions.platform = "macos-test".into();
    b.bot_memories.insert("ws".into(), Default::default());
    b.automations.scheduler_paused = !b.automations.scheduler_paused;
    b.capabilities.skillhub_categories.push("code".into());
    b.chat_error = Some((crate::state::delivery::Scope::bot(&a, "ws"), "err".into()));
    b.profile_results
        .insert(("ws".into(), true), (std::time::Instant::now(), true));
    b.automation_created = Some(std::time::Instant::now());
    b.automation_accepted = Some(std::time::Instant::now());
    b.settings_saved = Some(std::time::Instant::now());
    b.last_error = Some("last".into());
    b.connection_label = "reconnecting:3".into();
    b.generation += 5;
    b.server_version = "0.2.1".into();
    b.daemon_pid = 999;
    b.draft_epoch += 1;
    let conv = b.conversations.entry("ws".into()).or_default();
    conv.pending = std::sync::Arc::new(vec![crate::state::approvals::Pending {
        id: "p-1".into(),
        session: String::new(),
        created_at: String::new(),
        title: "Approval".into(),
        policy: serde_json::json!(1),
        actions: vec!["allow_once".into()],
        obligation: false,
        upload: false,
        review: String::new(),
        ..Default::default()
    }]);
    conv.decisions.push(Default::default());
    conv.needs_you_banner = Some(Default::default());
    assert!(same_layout(&a, &b));

    let mut c = a.clone();
    c.locale = "en".into();
    assert!(!same_layout(&a, &c));
    let mut d = a.clone();
    d.ready = !d.ready;
    assert!(!same_layout(&a, &d));
    let mut e = a.clone();
    e.global_pinned = !e.global_pinned;
    assert!(!same_layout(&a, &e));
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
    assert!(
        bot.active_sessions.is_empty(),
        "Item #735: Matter items must never populate bot.active_sessions"
    );

    let tray = crate::ui::tray::project_tray_snapshot(&roster);
    assert_eq!(tray.needs_you_count, 1);
    assert_eq!(tray.needs_you.len(), 1);
}

#[test]
fn r43_pure_title_strips_duplicate_status_suffix() {
    use crate::rpc::{LocalizedText, MatterProjectionItem};
    use crate::ui::i18n::Locale;

    let item = MatterProjectionItem {
        matter_id: "m-71".into(),
        number: Some(71),
        title: "排查 #68 查看变更对比".into(),
        display: Some(LocalizedText {
            zh: "#71 排查 #68 查看变更对比 · 需要拍板".into(),
            en: "#71 Investigate #68 diff · Decision required".into(),
        }),
        ..Default::default()
    };
    assert_eq!(item.pure_title(Locale::ZhCn), "#71 排查 #68 查看变更对比");

    let fallback = MatterProjectionItem {
        matter_id: "m-70".into(),
        number: Some(70),
        title: String::new(),
        display: Some(LocalizedText {
            zh: "#70 核验任务 · 已汇报结果".into(),
            en: "#70 Verify task · Delivered".into(),
        }),
        ..Default::default()
    };
    assert_eq!(fallback.pure_title(Locale::ZhCn), "#70 核验任务");
}

#[test]
fn r43_concurrent_streaming_and_matter_updates_zero_remounts() {
    use crate::rpc::{
        BotListItem, ConversationMessage, ConversationRole, MatterDetailSnapshot,
        MatterPresentationPhase, MatterPresentationTone, MatterPresentationV1,
        MatterProjectionItem, ProjectionSnapshot,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let frame_changes = Arc::new(AtomicUsize::new(0));
    let roster_changes = Arc::new(AtomicUsize::new(0));
    let detail_68_changes = Arc::new(AtomicUsize::new(0));
    let conv_mount_count = Arc::new(AtomicUsize::new(0));
    let detail_68_mount_count = Arc::new(AtomicUsize::new(0));
    let elapsed_tick_roster_changes = Arc::new(AtomicUsize::new(0));

    let f_cnt = frame_changes.clone();
    let r_cnt = roster_changes.clone();
    let d_cnt = detail_68_changes.clone();
    let cm_cnt = conv_mount_count.clone();
    let dm_cnt = detail_68_mount_count.clone();
    let er_cnt = elapsed_tick_roster_changes.clone();

    let mut init = RuntimeSnapshot {
        ready: true,
        connected: true,
        locale: "zh".into(),
        ..Default::default()
    };
    let ws = "ws-dapi".to_owned();
    init.bots.push(BotListItem {
        workspace_id: ws.clone(),
        name: Some("大皮".into()),
        ..Default::default()
    });
    init.matter_details.insert(
        "m-68".into(),
        MatterDetailSnapshot {
            workspace_id: ws.clone(),
            matter_id: "m-68".into(),
            number: 68,
            title: "历史失败任务".into(),
            status: "failed".into(),
            ..Default::default()
        },
    );
    let mut proj = ProjectionSnapshot::default();
    for (id, n, label) in [("m-74", 74, "18s"), ("m-75", 75, "18s")] {
        proj.items.push(MatterProjectionItem {
            matter_id: id.into(),
            number: Some(n),
            title: format!("后台任务 {n}"),
            presentation: Some(MatterPresentationV1 {
                phase: MatterPresentationPhase::Running,
                tone: MatterPresentationTone::Active,
                badge_label: crate::rpc::LocalizedText {
                    zh: "执行中".into(),
                    en: "Running".into(),
                },
                ..Default::default()
            }),
            elapsed_label: Some(label.into()),
            ..Default::default()
        });
    }
    init.projections.insert(ws.clone(), proj);
    init.conversations
        .entry(ws.clone())
        .or_default()
        .messages
        .push(ConversationMessage {
            id: "stream-1".into(),
            role: ConversationRole::Assistant,
            content: "start ".into(),
            streaming: true,
            ..Default::default()
        });

    struct Counters {
        seed: RuntimeSnapshot,
        frame_changes: Arc<AtomicUsize>,
        roster_changes: Arc<AtomicUsize>,
        detail_68_changes: Arc<AtomicUsize>,
        conv_mount_count: Arc<AtomicUsize>,
        detail_68_mount_count: Arc<AtomicUsize>,
        elapsed_tick_roster_changes: Arc<AtomicUsize>,
    }
    static STRESS_CTX: std::sync::Mutex<Option<Counters>> = std::sync::Mutex::new(None);
    *STRESS_CTX.lock().unwrap() = Some(Counters {
        seed: init.clone(),
        frame_changes: f_cnt.clone(),
        roster_changes: r_cnt.clone(),
        detail_68_changes: d_cnt.clone(),
        conv_mount_count: cm_cnt.clone(),
        detail_68_mount_count: dm_cnt.clone(),
        elapsed_tick_roster_changes: er_cnt.clone(),
    });

    #[component]
    fn StressHarness() -> impl IntoElement {
        let ctx = STRESS_CTX.lock().unwrap().take().unwrap();
        let s = ctx.seed;
        let frame = signal(s.clone());
        let fields = RuntimeFields::new(&s);
        let detail_68 = fields.matter_detail("m-68");
        let elapsed_74 = fields.matter_elapsed("m-74");
        let ws_key = "ws-dapi".to_owned();

        let fc = ctx.frame_changes.clone();
        effect(move || {
            let _ = frame.get();
            fc.fetch_add(1, Ordering::SeqCst);
        });
        let rc = ctx.roster_changes.clone();
        effect(move || {
            let _ = fields.roster.get();
            rc.fetch_add(1, Ordering::SeqCst);
        });
        let dc = ctx.detail_68_changes.clone();
        effect(move || {
            let _ = detail_68.get();
            dc.fetch_add(1, Ordering::SeqCst);
        });

        let cm = ctx.conv_mount_count.clone();
        let dm = ctx.detail_68_mount_count.clone();
        let er = ctx.elapsed_tick_roster_changes.clone();
        let fc2 = ctx.frame_changes.clone();
        let rc2 = ctx.roster_changes.clone();
        let dc2 = ctx.detail_68_changes.clone();
        let status_label = signal("pending");

        let root_view = dynamic(move || {
            let _ = frame.get();
            let cm_inner = cm.clone();
            let dm_inner = dm.clone();
            let status_sig = status_label;
            view()
                .child(dynamic(move || {
                    cm_inner.fetch_add(1, Ordering::SeqCst);
                    text("conversation-mounted")
                }))
                .child(dynamic(move || {
                    let _ = detail_68.get();
                    dm_inner.fetch_add(1, Ordering::SeqCst);
                    text("detail-68-mounted")
                }))
                .child(text(move || elapsed_74.get()))
                .child(text(move || status_sig.get()))
        });

        let base_f = fc2.clone();
        let base_r = rc2.clone();
        let base_d = dc2.clone();
        let cur_init = s;
        set_timeout(std::time::Duration::from_millis(10), move || {
            let bf = base_f.load(Ordering::SeqCst);
            let br = base_r.load(Ordering::SeqCst);
            let bd = base_d.load(Ordering::SeqCst);
            let mut cur = cur_init.clone();

            // 100 streaming assistant tokens + 1 input_prediction update.
            for tok in 0..100 {
                cur.revision += 1;
                let conv = cur.conversations.entry(ws_key.clone()).or_default();
                conv.messages[0].content.push('x');
                if tok == 50 {
                    cur.input_predictions
                        .insert(ws_key.clone(), Default::default());
                }
                fields.publish(frame, cur.clone());
            }
            // 20 background #74 / #75 project.matter.changed writes (never touch #68!).
            for rev in 1..=20 {
                cur.revision += 1;
                let mid = if rev % 2 == 0 { "m-74" } else { "m-75" };
                cur.matter_details.insert(
                    mid.into(),
                    MatterDetailSnapshot {
                        workspace_id: ws_key.clone(),
                        matter_id: mid.into(),
                        number: if mid == "m-74" { 74 } else { 75 },
                        revision: rev,
                        ..Default::default()
                    },
                );
                fields.publish(frame, cur.clone());
            }
            // 5 elapsed_label ticks on #74 and #75 (18s -> 23s).
            let r_before_ticks = base_r.load(Ordering::SeqCst);
            for sec in 19..=23 {
                cur.revision += 1;
                if let Some(p) = cur.projections.get_mut(&ws_key) {
                    p.wire.snapshot_seq += 1;
                    for item in &mut p.items {
                        item.elapsed_label = Some(format!("{sec}s"));
                    }
                }
                fields.publish(frame, cur.clone());
            }
            let r_after_ticks = base_r.load(Ordering::SeqCst);
            er.store(
                r_after_ticks.saturating_sub(r_before_ticks),
                Ordering::SeqCst,
            );
            let f_after = base_f.load(Ordering::SeqCst);
            let d_after = base_d.load(Ordering::SeqCst);
            base_f.store(f_after.saturating_sub(bf), Ordering::SeqCst);
            base_d.store(d_after.saturating_sub(bd), Ordering::SeqCst);
            base_r.store(r_after_ticks.saturating_sub(br), Ordering::SeqCst);
            status_label.set("stress-done");
        });

        root_view
    }

    let root = nsh_testing::windowed_root::<StressHarness>();
    let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig::new(root)).unwrap();
    app.wait_for("stress-done").unwrap();
    assert_eq!(
        frame_changes.load(Ordering::SeqCst),
        0,
        "frame must not churn"
    );
    assert_eq!(
        conv_mount_count.load(Ordering::SeqCst),
        1,
        "conversation-list must mount once"
    );
    assert_eq!(
        detail_68_mount_count.load(Ordering::SeqCst),
        1,
        "#68 detail must mount once"
    );
    assert_eq!(
        detail_68_changes.load(Ordering::SeqCst),
        0,
        "#68 signal must never fire"
    );
    assert_eq!(
        elapsed_tick_roster_changes.load(Ordering::SeqCst),
        0,
        "elapsed ticks must never rebuild roster"
    );
    assert_eq!(
        roster_changes.load(Ordering::SeqCst),
        0,
        "roster must not rebuild"
    );
}
