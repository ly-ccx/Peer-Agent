use super::ProjectHostRuntime;
use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::group_chat::GroupChatOrchestrator;
use peer_project_agent::{BotProfile, now_iso, parse_iso_ms};
use peer_protocol::presence::{
    MarkPresenceRead, PresenceChanged, PresenceEntityKind, PresenceSnapshot, PresenceState,
    SnapshotPresence,
};
use peer_store::{
    ApprovalStore, StoreError,
    matter::{MatterQuery, MatterStore, MatterStoreError, MatterStoreResult},
    presence::PresenceReads,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

const TTL_MS: i64 = 60_000;
const PUBLISH_INTERVAL: Duration = Duration::from_millis(250);

struct Projection {
    snapshot: PresenceSnapshot,
    expires_at: Option<Instant>,
}

struct Entry {
    projection: Projection,
    sent: Option<(Instant, PresenceSnapshot)>,
}

#[derive(Default)]
struct Queue {
    dirty: HashSet<String>,
    deferred: HashMap<String, Instant>,
    matters: HashMap<String, HashSet<String>>,
    entries: HashMap<String, Entry>,
    next_revision: u64,
}

pub(super) struct Presence {
    generation: String,
    queue: Mutex<Queue>,
    turns: Mutex<HashMap<String, peer_store::matter::v10::TurnPresenceMemo>>,
    wake: Notify,
}

type DueWork = (HashSet<String>, Vec<(String, HashSet<String>)>);
impl Presence {
    fn take_due(&self) -> Option<DueWork> {
        match self.queue.lock() {
            Ok(mut queue) => {
                let at = Instant::now();
                let due: Vec<_> = queue
                    .entries
                    .iter_mut()
                    .filter_map(|(ws, entry)| {
                        entry
                            .projection
                            .expires_at
                            .filter(|deadline| *deadline <= at)?;
                        entry.projection.expires_at = None;
                        Some(ws.clone())
                    })
                    .collect();
                queue.dirty.extend(due);
                let q = &mut *queue;
                q.deferred.retain(|ws, deadline| {
                    if *deadline > at {
                        return true;
                    }
                    q.dirty.insert(ws.clone());
                    false
                });
                let dirty = std::mem::take(&mut queue.dirty);
                let matters = dirty
                    .iter()
                    .filter_map(|ws| queue.matters.remove(ws).map(|ids| (ws.clone(), ids)))
                    .collect::<Vec<_>>();
                Some((dirty, matters))
            }
            Err(_) => None,
        }
    }

    pub(super) fn new() -> Self {
        Self {
            generation: uuid::Uuid::new_v4().to_string(),
            queue: Mutex::new(Queue::default()),
            turns: Default::default(),
            wake: Notify::new(),
        }
    }

    pub(crate) fn invalidate(&self, workspaces: impl IntoIterator<Item = String>) {
        if let Ok(mut queue) = self.queue.lock() {
            for id in workspaces {
                queue.deferred.remove(&id);
                queue.dirty.insert(id);
            }
        }
        self.wake.notify_one();
    }

    fn defer(&self, workspaces: impl IntoIterator<Item = String>) {
        if let Ok(mut q) = self.queue.lock() {
            let was_empty = q.deferred.is_empty();
            for id in workspaces {
                if !q.dirty.contains(&id) {
                    q.deferred
                        .entry(id)
                        .or_insert_with(|| Instant::now() + PUBLISH_INTERVAL);
                }
            }
            if was_empty && !q.deferred.is_empty() {
                self.wake.notify_one();
            }
        }
    }

    fn apply(&self, workspace: &str, projected: Option<Projection>, mark_observed_if_unsent: bool) {
        let Ok(mut queue) = self.queue.lock() else {
            return;
        };
        if let Some(projected) = &projected
            && let Some(existing) = queue.entries.get_mut(workspace)
            && equivalent(&existing.projection.snapshot, &projected.snapshot)
        {
            existing.projection.expires_at = projected.expires_at;
            return;
        }
        let Some(mut projection) = projected else {
            if let Some(existing) = queue.entries.get_mut(workspace) {
                existing.projection.snapshot.activity_summary.clear();
            }
            return;
        };
        queue.next_revision = queue.next_revision.saturating_add(1);
        projection.snapshot.revision = queue.next_revision;
        let sent = queue
            .entries
            .remove(workspace)
            .and_then(|entry| entry.sent)
            .or_else(|| {
                mark_observed_if_unsent.then(|| (Instant::now(), projection.snapshot.clone()))
            });
        queue
            .entries
            .insert(workspace.to_owned(), Entry { projection, sent });
    }

    fn snapshot_for(&self, workspace: &str) -> Option<PresenceSnapshot> {
        self.queue
            .lock()
            .ok()?
            .entries
            .get(workspace)
            .map(|entry| entry.projection.snapshot.clone())
            .filter(|snapshot| !snapshot.activity_summary.is_empty())
    }

    fn notifications(&self, now: Instant) -> (Vec<PresenceChanged>, Option<Instant>) {
        let Ok(mut queue) = self.queue.lock() else {
            return (Vec::new(), None);
        };
        let mut changes = Vec::new();
        let mut deadline = queue.deferred.values().copied().min();
        let update = |snapshot: &PresenceSnapshot, revision, state| PresenceChanged {
            server_generation: self.generation.clone(),
            entity_id: snapshot.entity_id.clone(),
            entity_kind: snapshot.entity_kind,
            revision,
            state,
        };
        let revoked: Vec<_> = queue
            .entries
            .iter()
            .filter_map(|(id, entry)| {
                entry
                    .projection
                    .snapshot
                    .activity_summary
                    .is_empty()
                    .then_some(id.clone())
            })
            .collect();
        for id in revoked {
            if let Some(entry) = queue.entries.remove(&id) {
                queue.next_revision = queue.next_revision.saturating_add(1);
                changes.push(update(
                    &entry.projection.snapshot,
                    queue.next_revision,
                    PresenceState::Idle,
                ));
            }
        }
        for entry in queue.entries.values_mut() {
            let snapshot = &entry.projection.snapshot;
            if let Some(expires) = entry.projection.expires_at {
                deadline = Some(deadline.map_or(expires, |current: Instant| current.min(expires)));
            }
            if let Some((published, previous)) = &entry.sent {
                if equivalent(previous, snapshot) {
                    continue;
                }
                let urgent = matches!(
                    snapshot.state,
                    PresenceState::NeedsYou | PresenceState::Blocked
                ) && previous.state != snapshot.state
                    || (snapshot.completion_id.is_some()
                        && snapshot.completion_id != previous.completion_id);
                let earliest = *published + PUBLISH_INTERVAL;
                if !urgent && now < earliest {
                    deadline = Some(deadline.map_or(earliest, |current| current.min(earliest)));
                    continue;
                }
            }
            changes.push(update(snapshot, snapshot.revision, snapshot.state));
            entry.sent = Some((now, snapshot.clone()));
        }
        (changes, deadline)
    }
}

fn equivalent(a: &PresenceSnapshot, b: &PresenceSnapshot) -> bool {
    a.state == b.state
        && a.activity_summary == b.activity_summary
        && a.active_matter_count == b.active_matter_count
        && a.pending_approval_count == b.pending_approval_count
        && a.active_run_count == b.active_run_count
        && a.completion_id == b.completion_id
}

struct BatchPresenceContext<'a> {
    at: String,
    now: i64,
    global_visible: bool,
    registry_ids: HashSet<String>,
    profiles: HashMap<String, BotProfile>,
    sessions_by_workspace: HashMap<String, Vec<peer_project_agent::WorkSessionSummary>>,
    matter_store: MatterStore,
    approvals: ApprovalStore,
    reads: PresenceReads<'a>,
}

impl<'a> BatchPresenceContext<'a> {
    fn new(runtime: &'a ProjectHostRuntime, ids: &HashSet<String>) -> MatterStoreResult<Self> {
        let at = now_iso();
        let now = parse_iso_ms(&at).unwrap_or_default();
        let global_visible = peer_project_agent::global_bot_preferences(&runtime.data_home)
            .is_ok_and(|preferences| preferences.visible);
        let registry_ids: HashSet<String> = runtime
            .host
            .registry()
            .list()
            .map_err(|_| MatterStoreError::Unavailable)?
            .into_iter()
            .map(|entry| entry.workspace_id)
            .collect();
        let profiles: HashMap<String, BotProfile> = runtime
            .active_profiles()
            .into_iter()
            .map(|profile| (profile.workspace_id.clone(), profile))
            .collect();
        let mut sessions_by_workspace: HashMap<
            String,
            Vec<peer_project_agent::WorkSessionSummary>,
        > = HashMap::new();
        for id in ids.iter().filter(|id| profiles.contains_key(*id)) {
            sessions_by_workspace.insert(
                id.clone(),
                runtime.host.supervisor().workspace_presence_sessions(id)?,
            );
        }
        let mut matter_store = MatterStore::new(&runtime.data_home);
        matter_store.begin_read_request()?;
        Ok(Self {
            at,
            now,
            global_visible,
            registry_ids,
            profiles,
            sessions_by_workspace,
            matter_store,
            approvals: ApprovalStore::new(&runtime.data_home),
            reads: PresenceReads::new(&runtime.data_home),
        })
    }

    fn visible_bot(&self, workspace: &str) -> Option<BotProfile> {
        let profile = self.profiles.get(workspace)?;
        if !profile.is_active() || !self.registry_ids.contains(workspace) {
            return None;
        }
        if profile.is_global() && !self.global_visible {
            return None;
        }
        Some(profile.clone())
    }
}

impl ProjectHostRuntime {
    pub(crate) fn start_presence(self: &Arc<Self>) {
        let runtime = Arc::clone(self);
        self.spawner.spawn_send(async move {
            let shutdown = runtime.peer.shutdown_child_token();
            loop {
                let Some((mut dirty,matters))=runtime.presence.take_due() else {break};
                if !dirty.is_empty() {
                    let reader = Arc::clone(&runtime);
                    let deadline = peer_store::ReadDeadline::after(Duration::from_secs(5));
                    let _ = tokio::task::spawn_blocking(move || {
                        let _limit = peer_store::ReadDeadline::background(deadline);
                        if peer_store::ReadDeadline::expired() {return;}
                        for (ws,ids) in matters{
                            match MatterStore::new(&reader.data_home).query(&ws,MatterQuery::origin_groups(ids)){
                                Ok(Some(groups))=>dirty.extend(groups),
                                Ok(None)=>(),
                                Err(_)=>return,
                            }
                        }
                        if dirty.len() > 1 {
                            let _=reader.sync_presence_batch(dirty, false);
                        } else if let Some(workspace) = dirty.into_iter().next() {
                            reader.sync_presence(&workspace);
                        }
                    }).await;
                }
                let (notifications, deadline) = runtime.presence.notifications(Instant::now());
                for update in notifications {
                    let _ = runtime.peer.emit::<peer_contract::registry::PresenceChanged>(update).await;
                }
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    _ = runtime.presence.wake.notified() => (),
                    _ = async {
                        if let Some(deadline) = deadline { tokio::time::sleep_until(deadline).await; }
                        else { std::future::pending::<()>().await; }
                    } => (),
                }
            }
        });
    }

    pub(crate) fn invalidate_presence(&self, method: &str, params: &Value) {
        match method {
            peer_contract::registry::GROUP_CHAT_CHANGED => self
                .presence
                .invalidate(params["groupChatId"].as_str().map(str::to_owned)),
            peer_contract::registry::PROJECT_BOT_CHANGED
            | peer_contract::registry::PROJECT_BOT_CONVERSATION_CHANGED => {
                let ids = params["workspaceIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .chain(params["workspaceId"].as_str())
                    .map(str::to_owned);
                if params["finished"] == true
                    || params["completed"] == true
                    || params["revoked"] == true
                    || params["needsApproval"] == true
                {
                    self.presence.invalidate(ids);
                } else {
                    self.presence.defer(ids);
                }
            }
            peer_contract::registry::PROJECT_BOT_ACTIVITY => {
                let id = params["workspaceId"].as_str().map(str::to_owned);
                if params["activity"]["finishedAt"].is_string()
                    || matches!(
                        params["activity"]["phase"].as_str(),
                        Some(
                            "done"
                                | "error"
                                | "stopped"
                                | "disposed"
                                | "cancelled"
                                | "canceled"
                                | "awaiting_permission"
                                | "idle"
                        )
                    )
                {
                    self.presence.invalidate(id);
                } else {
                    self.presence.defer(id);
                }
            }
            peer_contract::registry::PROJECT_MATTER_CHANGED => {
                if let Some(workspace) = params["workspaceId"].as_str() {
                    if let Some(id) = params["matterId"].as_str()
                        && let Ok(mut queue) = self.presence.queue.lock()
                    {
                        queue
                            .matters
                            .entry(workspace.to_owned())
                            .or_default()
                            .insert(id.to_owned());
                    }
                    let ids = [workspace.to_owned()];
                    if params["completed"] == true
                        || params["needsApproval"] == true
                        || params["revoked"] == true
                    {
                        self.presence.invalidate(ids);
                    } else {
                        self.presence.defer(ids);
                    }
                }
            }
            peer_contract::registry::PROJECT_BOT_GLOBAL_PREFERENCES_CHANGED => {
                self.presence.invalidate(
                    self.active_profiles()
                        .into_iter()
                        .filter(BotProfile::is_global)
                        .map(|profile| profile.workspace_id),
                )
            }
            _ => (),
        }
    }

    fn visible_bot(&self, workspace: &str) -> Option<BotProfile> {
        let profile = self
            .host
            .profiles()
            .read(workspace)
            .filter(BotProfile::is_active)?;
        self.host.registry().get(workspace).ok().flatten()?;
        if profile.is_global()
            && !peer_project_agent::global_bot_preferences(&self.data_home)
                .is_ok_and(|preferences| preferences.visible)
        {
            return None;
        }
        Some(profile)
    }

    fn sync_presence(&self, workspace: &str) {
        // Synchronize explicit reads and background invalidations to prevent older observations
        // from superseding newer ones for the same Bot.
        let Ok(_read) = self.presence_observation.lock() else {
            return;
        };
        let projection = match self.visible_bot(workspace) {
            Some(profile) => self.project_presence(profile).map(Some),
            None => self.project_group_presence(workspace),
        };
        let Ok(projection) = projection else {
            return;
        };
        if peer_store::ReadDeadline::expired() {
            return;
        }
        self.presence.apply(workspace, projection, false);
    }

    fn sync_presence_batch(
        &self,
        ids: impl IntoIterator<Item = String>,
        mark_observed_if_unsent: bool,
    ) -> MatterStoreResult<()> {
        let _limit = peer_store::ReadDeadline::enter(peer_store::ReadDeadline::after(
            Duration::from_secs(5),
        ));
        let _read = if mark_observed_if_unsent {
            self.presence_observation
                .try_lock()
                .map_err(|_| MatterStoreError::Busy)?
        } else {
            self.presence_observation
                .lock()
                .map_err(|_| MatterStoreError::Unavailable)?
        };
        if peer_store::ReadDeadline::expired() {
            return Err(MatterStoreError::Busy);
        }
        let ids = ids.into_iter().collect::<HashSet<_>>();
        let batch = BatchPresenceContext::new(self, &ids)?;
        let mut ready = Vec::with_capacity(ids.len());
        for workspace in ids {
            let projection = match batch.visible_bot(&workspace) {
                Some(profile) => Some(self.project_presence_with_batch(profile, &batch)?),
                None => self.project_group_presence(&workspace)?,
            };
            ready.push((workspace, projection));
        }
        if peer_store::ReadDeadline::expired() {
            return Err(MatterStoreError::Busy);
        }
        for (workspace, projection) in ready {
            self.presence
                .apply(&workspace, projection, mark_observed_if_unsent);
        }
        Ok(())
    }

    fn project_group_presence(&self, id: &str) -> MatterStoreResult<Option<Projection>> {
        let groups = GroupChatOrchestrator::new(&self.data_home);
        let Ok(group) = groups.get(id) else {
            return Ok(None);
        };
        let events = groups
            .window(id, None, None, 100)
            .map_err(|_| MatterStoreError::Unavailable)?
            .events;
        let last_terminal = events.iter().rev().find(|event| {
            event.kind == peer_protocol::group_chat::GroupEventKind::TurnState
                && matches!(
                    event.payload["state"].as_str(),
                    Some("completed" | "cancelled" | "failed" | "unknown")
                )
        });
        let at = now_iso();
        let now = parse_iso_ms(&at).unwrap_or_default();
        let mut active_matters = 0u64;
        let mut matter_runs = 0u64;
        let mut matter_decisions = HashSet::new();
        let mut matter_blocked = false;
        let store = MatterStore::new(&self.data_home);
        for member in &group.effective_members {
            if let Some(facts) =
                store.query(&member.bot_id, MatterQuery::group_presence_facts(id))?
            {
                active_matters += facts.active;
                matter_runs += facts.active_runs;
                matter_decisions.extend(facts.decisions);
                matter_blocked |= facts.blocked;
            }
        }
        let needs_human = matches!(
            group.turn_state.as_deref(),
            Some("waiting_approval" | "waiting_input")
        ) || !matter_decisions.is_empty();
        let completion = last_terminal
            .filter(|event| event.payload["state"] == "completed" && group.turn_id.is_none())
            .and_then(|event| {
                let id = format!("group:{}", event.event_id);
                let ttl = parse_iso_ms(&event.at)?
                    .saturating_add(TTL_MS)
                    .saturating_sub(now);
                (ttl > 0).then_some((id, ttl as u64))
            })
            .filter(|(completion, _)| {
                !PresenceReads::new(&self.data_home)
                    .is_read(id, completion)
                    .unwrap_or(false)
            });
        let (state, summary) = if needs_human {
            (PresenceState::NeedsYou, "Group needs your decision")
        } else if group.turn_id.is_some() || matter_runs > 0 && !matter_blocked {
            (PresenceState::Working, "Group turn in progress")
        } else if matter_blocked
            || last_terminal.is_some_and(|event| event.payload["state"] == "unknown")
        {
            (
                PresenceState::Blocked,
                "Interrupted group run requires reconciliation",
            )
        } else if completion.is_some() {
            (PresenceState::DoneRecent, "Group turn completed")
        } else {
            (PresenceState::Idle, "Group is idle")
        };
        Ok(Some(Projection {
            expires_at: completion
                .as_ref()
                .map(|(_, ttl)| Instant::now() + Duration::from_millis(*ttl)),
            snapshot: PresenceSnapshot {
                entity_id: id.into(),
                entity_kind: PresenceEntityKind::Group,
                state,
                activity_summary: summary.into(),
                active_matter_count: active_matters,
                pending_approval_count: matter_decisions.len() as u64
                    + u64::from(group.turn_state.as_deref() == Some("waiting_approval")),
                active_run_count: u64::from(group.turn_id.is_some()) + matter_runs,
                source_label: None,
                completion_id: completion.map(|(id, _)| id),
                updated_at: at,
                revision: 0,
            },
        }))
    }

    fn project_presence(&self, profile: BotProfile) -> MatterStoreResult<Projection> {
        let at = now_iso();
        let now = parse_iso_ms(&at).unwrap_or_default();
        let catalog = self
            .host
            .supervisor()
            .workspace_presence_sessions(&profile.workspace_id)?;
        let sessions: Vec<_> = catalog
            .iter()
            .filter(|session| session.workspace_id == profile.workspace_id)
            .collect();
        let approvals = ApprovalStore::new(&self.data_home);
        let matter_store = MatterStore::new(&self.data_home);
        let reads = PresenceReads::new(&self.data_home);
        self.project_presence_from_parts(
            profile,
            &at,
            now,
            &sessions,
            &approvals,
            &matter_store,
            &reads,
        )
    }

    fn project_presence_with_batch(
        &self,
        profile: BotProfile,
        batch: &BatchPresenceContext<'_>,
    ) -> MatterStoreResult<Projection> {
        let sessions: Vec<_> = batch
            .sessions_by_workspace
            .get(&profile.workspace_id)
            .map(|items| items.iter().collect())
            .unwrap_or_default();
        self.project_presence_from_parts(
            profile,
            &batch.at,
            batch.now,
            &sessions,
            &batch.approvals,
            &batch.matter_store,
            &batch.reads,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn project_presence_from_parts(
        &self,
        profile: BotProfile,
        at: &str,
        now: i64,
        sessions: &[&peer_project_agent::WorkSessionSummary],
        approvals: &ApprovalStore,
        matter_store: &MatterStore,
        reads: &PresenceReads<'_>,
    ) -> MatterStoreResult<Projection> {
        let workspace = profile.workspace_id;
        let active_turn = self
            .active_turns
            .lock()
            .is_ok_and(|turns| turns.contains_key(&workspace));
        let mut runs = HashSet::new();
        let mut pending = HashSet::new();
        let mut blocked = self.host.failure_hold(&workspace).is_some()
            || self
                .input_delivery_blocker_for(
                    &workspace,
                    &peer_project_agent::matter::ConversationThreadTarget::MainChat,
                )
                .is_some();
        for session in sessions {
            if matches!(
                session.status.as_str(),
                "queued"
                    | "starting"
                    | "running"
                    | "verifying"
                    | "waiting_approval"
                    | "waiting_user"
                    | "awaiting_outcome"
            ) {
                runs.insert(&session.session_id);
            }
            blocked |= matches!(
                session.status.as_str(),
                "blocked" | "awaiting_outcome" | "verification_failed"
            ) || session.phase == "blocked";
        }
        pending.extend(
            approvals
                .pending_presence_ids(&workspace, |deadline| {
                    deadline
                        .and_then(parse_iso_ms)
                        .is_none_or(|expiry| expiry > now)
                })
                .map_err(|_| MatterStoreError::Unavailable)?,
        );
        let mut memo = self
            .presence
            .turns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&workspace)
            .cloned()
            .unwrap_or_default();
        let (matters, (running, failed, turn_completion)) = matter_store.bot_presence_facts(
            &workspace,
            profile.registration_id.as_deref(),
            &mut memo,
        )?;
        let mut turns = self
            .presence
            .turns
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if peer_store::ReadDeadline::expired() {
            return Err(MatterStoreError::Busy);
        }
        if turns.len() >= 512 && !turns.contains_key(&workspace) {
            turns.clear();
        }
        turns.insert(workspace.clone(), memo);
        drop(turns);
        let active_turn = active_turn || running;
        blocked |= failed;
        pending.extend(matters.decisions);
        if sessions
            .iter()
            .any(|session| session.status == "waiting_user")
            && let Ok(state) = self.host.coordination().read_state(&workspace)
        {
            pending.extend(
                state["agentRequests"]
                    .as_object()
                    .into_iter()
                    .flat_map(|requests| {
                        requests
                            .iter()
                            .filter(|(_, request)| {
                                request["responder"] == "user"
                                    && request["status"] == "open"
                                    && request["decisionCard"].is_object()
                            })
                            .map(|(id, _)| id.clone())
                    }),
            );
        }
        blocked |= matters.blocked;
        let completion = if pending.is_empty() && !blocked && !active_turn && runs.is_empty() {
            let matter_completion = matters
                .completion
                .and_then(|(id, at)| Some((format!("matter:{id}"), parse_iso_ms(&at)?)));
            let session_completion = sessions
                .iter()
                .filter(|session| session.accepted && session.status == "accepted")
                .filter_map(|session| {
                    let at = session
                        .result_accepted_at
                        .as_deref()
                        .and_then(parse_iso_ms)?;
                    Some((
                        format!(
                            "run:{}:{}",
                            session.session_id,
                            session.follow_up_epoch.unwrap_or(0)
                        ),
                        at,
                    ))
                });
            turn_completion
                .into_iter()
                .chain(matter_completion)
                .chain(session_completion)
                .max_by_key(|(_, at)| *at)
                .filter(|(id, at)| {
                    (0..TTL_MS).contains(&now.saturating_sub(*at))
                        && reads.is_read(&workspace, id).is_ok_and(|read| !read)
                })
        } else {
            None
        };
        let (state, activity_summary) = if !pending.is_empty() {
            (PresenceState::NeedsYou, "Waiting for your decision")
        } else if blocked {
            (PresenceState::Blocked, "Work is blocked")
        } else if active_turn || !runs.is_empty() {
            (PresenceState::Working, "Working")
        } else if completion.is_some() {
            (PresenceState::DoneRecent, "Recently finished")
        } else {
            (PresenceState::Idle, "Idle")
        };
        let completion = completion.filter(|_| state == PresenceState::DoneRecent);
        let expires_at = completion.as_ref().map(|(_, completed)| {
            Instant::now() + Duration::from_millis((completed + TTL_MS - now).max(0) as u64)
        });
        Ok(Projection {
            expires_at,
            snapshot: PresenceSnapshot {
                entity_id: workspace,
                entity_kind: PresenceEntityKind::Bot,
                state,
                activity_summary: activity_summary.into(),
                active_matter_count: matters.active,
                pending_approval_count: pending.len() as u64,
                active_run_count: runs.len() as u64,
                source_label: None,
                completion_id: completion.map(|(id, _)| id),
                updated_at: at.to_owned(),
                revision: 0,
            },
        })
    }
}

pub(crate) fn snapshot(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let _limit =
        peer_store::ReadDeadline::enter(peer_store::ReadDeadline::after(Duration::from_secs(5)));
    let query: SnapshotPresence = if params.is_null() {
        SnapshotPresence::default()
    } else {
        serde_json::from_value(params)
            .map_err(|_| RpcError::invalid_params("Invalid Presence selection"))?
    };
    let runtime = &ctx.project_host;
    let mut snapshots = Vec::new();
    let mut ids = query.entity_ids.unwrap_or_else(|| {
        let mut ids = Vec::new();
        if query.entity_kind != Some(PresenceEntityKind::Group) {
            ids.extend(
                runtime
                    .active_profiles()
                    .into_iter()
                    .map(|profile| profile.workspace_id),
            );
        }
        if query.entity_kind != Some(PresenceEntityKind::Bot) {
            ids.extend(
                peer_store::group_chat::GroupChatStore::new(&runtime.data_home)
                    .ids()
                    .unwrap_or_default(),
            );
        }
        ids
    });
    ids.sort();
    ids.dedup();
    runtime
        .sync_presence_batch(ids.iter().cloned(), true)
        .map_err(|_| RpcError::internal_error("Presence unavailable"))?;
    for id in ids {
        if let Some(snapshot) = runtime.presence.snapshot_for(&id)
            && query
                .entity_kind
                .is_none_or(|kind| kind == snapshot.entity_kind)
        {
            snapshots.push(snapshot);
        }
    }
    if peer_store::ReadDeadline::expired() {
        return Err(RpcError::internal_error("Presence unavailable"));
    }
    runtime.presence.wake.notify_one();
    Ok(json!({"ok":true,"serverGeneration":runtime.presence.generation,"snapshots":snapshots}))
}

pub(crate) fn mark_read(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let mark: MarkPresenceRead = serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("Invalid Presence read marker"))?;
    let runtime = &ctx.project_host;
    let project = || {
        if mark.entity_kind == Some(PresenceEntityKind::Group) {
            runtime.project_group_presence(&mark.entity_id)
        } else {
            runtime
                .visible_bot(&mark.entity_id)
                .map(|profile| runtime.project_presence(profile))
                .transpose()
        }
    };
    if project()
        .map_err(|_| RpcError::internal_error("Presence unavailable"))?
        .is_none()
    {
        return Ok(json!({"ok":false,"code":"NOT_FOUND"}));
    }
    let outcome = PresenceReads::new(&runtime.data_home).mark(
        &mark.entity_id,
        &mark.completion_id,
        &mark.operation_id,
        || {
            project().ok().flatten().is_some_and(|projection| {
                projection.snapshot.completion_id.as_deref() == Some(mark.completion_id.as_str())
            })
        },
    );
    Ok(match outcome {
        Ok(_) => {
            runtime.presence.invalidate([mark.entity_id]);
            json!({"ok":true,"completionId":mark.completion_id})
        }
        Err(StoreError::Conflict) => json!({"ok":false,"code":"OPERATION_ID_CONFLICT"}),
        Err(error) => json!({"ok":false,"code":error.code()}),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presence_refreshes_from_committed_private_turns_and_rejects_damage() {
        use super::super::{logical_fixture::*, wake_tests::catalog};
        let home = tempfile::tempdir().unwrap();
        let checkout = tempfile::tempdir().unwrap();
        catalog(home.path(), "mock-gpt");
        let host =
            peer_project_agent::NativeProjectHost::new(home.path(), "presence", Some(1)).unwrap();
        let (entry, p) = host.bind_workspace(checkout.path(), None).unwrap();
        let w = &entry.workspace_id;
        let bot = p.registration_id.as_deref().unwrap();
        let l = host.logical_main(&p).unwrap();
        let mut memo = peer_store::matter::v10::TurnPresenceMemo::default();
        let mut read = || {
            let cached = MatterStore::new(home.path())
                .bot_presence_facts(w, Some(bot), &mut memo)
                .unwrap()
                .1
                .2;
            let direct = MatterStore::new(home.path())
                .query(w, MatterQuery::turn_completion(bot))
                .unwrap()
                .flatten();
            assert_eq!(cached, direct);
            cached
        };
        assert_eq!(read(), None);
        seed_reply(
            &host,
            w,
            "first",
            "hello",
            json!({"content":"done","kind":"agent_reply","role":"assistant"}),
        );
        assert!(!admitted_anchor(home.path(), &l, "first").is_empty());
        let turn = private_records(home.path(), &l).pop().unwrap();
        assert_eq!(
            read().unwrap().0,
            format!("turn:{}", turn["turnId"].as_str().unwrap())
        );
        assert!(read().is_some());
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
            .unwrap()
            .execute(
                "UPDATE foreground_execution_records SET record_json='{}'",
                [],
            )
            .unwrap();
        assert_eq!(read(), None);
    }

    #[test]
    fn burst_coalesces_before_read_and_terminal_bypasses_window() {
        let p = Presence::new();
        for _ in 0..1000 {
            p.defer(["a".to_owned()]);
        }
        assert_eq!(p.queue.lock().unwrap().deferred.len(), 1);
        assert!(p.queue.lock().unwrap().dirty.is_empty());
        p.invalidate(["a".to_owned()]);
        assert!(p.queue.lock().unwrap().deferred.is_empty());
        assert_eq!(p.queue.lock().unwrap().dirty.len(), 1);
        assert_eq!(p.take_due().unwrap().0.len(), 1);
        assert!(p.take_due().unwrap().0.is_empty());
        for _ in 0..1000 {
            p.defer(["a".to_owned()]);
        }
        assert!(p.take_due().unwrap().0.is_empty());
        *p.queue.lock().unwrap().deferred.get_mut("a").unwrap() = Instant::now();
        assert_eq!(p.take_due().unwrap().0.len(), 1);
        assert!(p.take_due().unwrap().0.is_empty());
    }

    fn observation(state: PresenceState, count: u64) -> Projection {
        Projection {
            snapshot: PresenceSnapshot {
                entity_id: "bot".into(),
                entity_kind: PresenceEntityKind::Bot,
                state,
                activity_summary: "Workspace activity".into(),
                active_matter_count: count,
                pending_approval_count: 0,
                active_run_count: 0,
                source_label: None,
                completion_id: None,
                updated_at: now_iso(),
                revision: 0,
            },
            expires_at: None,
        }
    }

    #[test]
    fn presence_publishes_urgent_changes_immediately_and_throttles_ordinary_changes() {
        let presence = Presence::new();
        let at = Instant::now();
        let offset = |millis| at + Duration::from_millis(millis);

        presence.apply("bot", Some(observation(PresenceState::Working, 1)), false);
        assert_eq!(
            presence.notifications(at).0[0].state,
            PresenceState::Working
        );

        presence.apply("bot", Some(observation(PresenceState::Working, 2)), false);
        let (pending, next) = presence.notifications(offset(20));
        assert!(pending.is_empty());
        assert_eq!(next, Some(offset(250)));

        presence.apply("bot", Some(observation(PresenceState::NeedsYou, 2)), false);
        let (urgent, _) = presence.notifications(offset(21));
        assert_eq!(urgent[0].state, PresenceState::NeedsYou);

        presence.apply("bot", Some(observation(PresenceState::Blocked, 2)), false);
        assert_eq!(
            presence.notifications(offset(22)).0[0].state,
            PresenceState::Blocked
        );

        presence.apply("bot", Some(observation(PresenceState::Working, 3)), false);
        assert!(presence.notifications(offset(271)).0.is_empty());
        let (ordinary, _) = presence.notifications(offset(272));
        assert_eq!(ordinary[0].state, PresenceState::Working);
        presence.apply("bot", Some(observation(PresenceState::Working, 3)), false);
        assert!(presence.notifications(offset(600)).0.is_empty());

        presence.apply("bot", None, false);
        assert!(presence.snapshot_for("bot").is_none());
        assert_eq!(
            presence.notifications(offset(601)).0[0].state,
            PresenceState::Idle
        );
    }

    #[test]
    fn explicit_snapshot_hydration_suppresses_redundant_initial_notifications_but_emits_transitions()
     {
        let presence = Presence::new();
        let at = Instant::now();
        for i in 0..200 {
            let mut proj = observation(PresenceState::Idle, 0);
            proj.snapshot.entity_id = format!("bot-{i}");
            presence.apply(&format!("bot-{i}"), Some(proj), true);
        }
        let (initial, _) = presence.notifications(at);
        assert!(
            initial.is_empty(),
            "hydrating 200 idle bots during presence.snapshot must emit 0 redundant notifications, got {}",
            initial.len()
        );
        let mut working = observation(PresenceState::Working, 1);
        working.snapshot.entity_id = "bot-42".into();
        presence.apply("bot-42", Some(working), false);
        let (changes, _) = presence.notifications(at + Duration::from_millis(300));
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].entity_id, "bot-42");
        assert_eq!(changes[0].state, PresenceState::Working);
    }
}
