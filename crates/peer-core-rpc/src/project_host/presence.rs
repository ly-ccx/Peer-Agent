use super::ProjectHostRuntime;
use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::group_chat::GroupChatOrchestrator;
use peer_project_agent::{BotProfile, now_iso, parse_iso_ms};
use peer_protocol::presence::{
    MarkPresenceRead, PresenceChanged, PresenceEntityKind, PresenceSnapshot, PresenceState,
    SnapshotPresence,
};
use peer_store::{
    ApprovalStore, ConversationStore, SourceRevision, StoreError,
    matter::{MatterStore, MatterStoreError},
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

struct RecentTurn {
    conversation: String,
    source: (SourceRevision, [SourceRevision; 2]),
    completion: Option<(String, i64)>,
}

#[derive(Default)]
struct Queue {
    dirty: HashSet<String>,
    entries: HashMap<String, Entry>,
    recent_turns: HashMap<String, RecentTurn>,
    next_revision: u64,
}

pub(super) struct Presence {
    generation: String,
    queue: Mutex<Queue>,
    wake: Notify,
}

impl Presence {
    pub(super) fn new() -> Self {
        Self {
            generation: uuid::Uuid::new_v4().to_string(),
            queue: Mutex::new(Queue::default()),
            wake: Notify::new(),
        }
    }

    pub(crate) fn invalidate(&self, workspaces: impl IntoIterator<Item = String>) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.dirty.extend(workspaces);
        }
        self.wake.notify_one();
    }

    fn apply(&self, workspace: &str, projected: Option<Projection>) {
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
            queue.recent_turns.remove(workspace);
            if let Some(existing) = queue.entries.get_mut(workspace) {
                existing.projection.snapshot.activity_summary.clear();
            }
            return;
        };
        queue.next_revision = queue.next_revision.saturating_add(1);
        projection.snapshot.revision = queue.next_revision;
        let sent = queue.entries.remove(workspace).and_then(|entry| entry.sent);
        queue
            .entries
            .insert(workspace.to_owned(), Entry { projection, sent });
    }

    fn recent_turn_completion(
        &self,
        workspace: &str,
        history: &ConversationStore,
        conversation: &str,
    ) -> Option<(String, i64)> {
        let observe = || {
            Some((
                history.history_index_revision().ok()?,
                history.history_body_revision(conversation).ok()?,
            ))
        };
        let source = observe();
        if let Some(source) = &source
            && let Ok(queue) = self.queue.lock()
            && let Some(cached) = queue.recent_turns.get(workspace)
            && cached.conversation == conversation
            && &cached.source == source
        {
            return cached.completion.clone();
        }
        let mut rows = history
            .read_recent_committed_by_kind(conversation, "agent_turn", 1, 1024 * 1024)
            .ok()?;
        let completion = rows.pop().and_then(|turn| {
            if turn["meta"]["diagnosticTiming"]["completedForPresence"] != true {
                return None;
            }
            Some((
                format!("turn:{}", turn["turnId"].as_str()?),
                turn["createdAt"].as_str().and_then(parse_iso_ms)?,
            ))
        });
        // An empty observation is reusable too, but never after an unreadable
        // or changing source. The committed history stays authoritative.
        if let Some(source) = source
            && observe().as_ref() == Some(&source)
            && let Ok(mut queue) = self.queue.lock()
        {
            queue.recent_turns.insert(
                workspace.to_owned(),
                RecentTurn {
                    conversation: conversation.to_owned(),
                    source,
                    completion: completion.clone(),
                },
            );
        }
        completion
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
        let mut deadline = None;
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
                ) && previous.state != snapshot.state;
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

impl ProjectHostRuntime {
    pub(crate) fn start_presence(self: &Arc<Self>) {
        let runtime = Arc::clone(self);
        self.spawner.spawn_send(async move {
            let shutdown = runtime.peer.shutdown_child_token();
            loop {
                let dirty = match runtime.presence.queue.lock() {
                    Ok(mut queue) => {
                        let at = Instant::now();
                        let due: Vec<_> = queue.entries.iter_mut().filter_map(|(ws, entry)| {
                            entry.projection.expires_at.filter(|deadline| *deadline <= at)?;
                            entry.projection.expires_at = None;
                            Some(ws.clone())
                        }).collect();
                        queue.dirty.extend(due);
                        std::mem::take(&mut queue.dirty)
                    }
                    Err(_) => break,
                };
                if !dirty.is_empty() {
                    let reader = Arc::clone(&runtime);
                    let _ = tokio::task::spawn_blocking(move || {
                        for workspace in dirty {
                            reader.sync_presence(&workspace);
                        }
                    }).await;
                }
                let (notifications, deadline) = runtime.presence.notifications(Instant::now());
                for update in notifications {
                    let _ = runtime.peer.notify("presence.changed", json!(update)).await;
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
            "group.chat.changed" => self
                .presence
                .invalidate(params["groupChatId"].as_str().map(str::to_owned)),
            "project.bot.changed" | "project.bot.conversationChanged" => {
                self.presence.invalidate(
                    params["workspaceIds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned),
                );
            }
            "project.bot.activity" => {
                self.presence
                    .invalidate(params["workspaceId"].as_str().map(str::to_owned));
            }
            "project.matter.changed" => {
                if let Some(workspace) = params["workspaceId"].as_str() {
                    let mut ids = vec![workspace.to_owned()];
                    if let Some(matter) = params["matterId"].as_str()
                        && let Ok(Some(group)) = MatterStore::new(&self.data_home)
                            .read::<_, MatterStoreError>(workspace, |read| {
                                Ok(read
                                    .map(|row| row.get(matter))
                                    .transpose()?
                                    .and_then(|doc| {
                                        doc["originGroupChatId"].as_str().map(str::to_owned)
                                    }))
                            })
                    {
                        ids.push(group);
                    }
                    self.presence.invalidate(ids);
                }
            }
            "project.bot.globalPreferences.changed" => self.presence.invalidate(
                self.active_profiles()
                    .into_iter()
                    .filter(BotProfile::is_global)
                    .map(|profile| profile.workspace_id),
            ),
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
        let projection = self
            .visible_bot(workspace)
            .map(|profile| self.project_presence(profile))
            .or_else(|| self.project_group_presence(workspace));
        self.presence.apply(workspace, projection);
    }

    fn project_group_presence(&self, id: &str) -> Option<Projection> {
        let groups = GroupChatOrchestrator::new(&self.data_home);
        let group = groups.get(id).ok()?;
        let events = groups.window(id, None, None, 100).ok()?.events;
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
            if let Ok(Some(facts)) = store.read::<_, MatterStoreError>(&member.bot_id, |read| {
                read.map(|read| read.group_presence_facts(id)).transpose()
            }) {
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
        Some(Projection {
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
        })
    }

    fn project_presence(&self, profile: BotProfile) -> Projection {
        let workspace = profile.workspace_id;
        let at = now_iso();
        let now = parse_iso_ms(&at).unwrap_or_default();
        let active_turn = self
            .active_turns
            .lock()
            .is_ok_and(|turns| turns.contains_key(&workspace));
        let catalog = self.host.supervisor().projected_delegated_summaries();
        let sessions: Vec<_> = catalog
            .iter()
            .filter(|session| session.workspace_id == workspace)
            .collect();
        let mut runs = HashSet::new();
        let mut pending = HashSet::new();
        let mut blocked = self.host.failure_hold(&workspace).is_some()
            || self
                .input_delivery_blocker_for(
                    &workspace,
                    &peer_project_agent::matter::ConversationThreadTarget::MainChat,
                )
                .is_some();
        for session in &sessions {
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
            ApprovalStore::new(&self.data_home)
                .pending_presence_ids(&workspace, |deadline| {
                    deadline
                        .and_then(parse_iso_ms)
                        .is_none_or(|expiry| expiry > now)
                })
                .unwrap_or_default(),
        );
        let matters = MatterStore::new(&self.data_home)
            .read::<_, MatterStoreError>(&workspace, |read| {
                read.map(|read| read.presence_facts())
                    .transpose()
                    .map(Option::unwrap_or_default)
            })
            .unwrap_or_default();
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
            let turn_completion = profile.agent_conversation_id.and_then(|conversation| {
                self.presence.recent_turn_completion(
                    &workspace,
                    &ConversationStore::new(&self.data_home),
                    &conversation,
                )
            });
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
                        && PresenceReads::new(&self.data_home)
                            .is_read(&workspace, id)
                            .is_ok_and(|read| !read)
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
        Projection {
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
                updated_at: at,
                revision: 0,
            },
        }
    }
}

pub(crate) fn snapshot(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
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
    for id in ids {
        runtime.sync_presence(&id);
        if let Some(snapshot) = runtime.presence.snapshot_for(&id)
            && query
                .entity_kind
                .is_none_or(|kind| kind == snapshot.entity_kind)
        {
            snapshots.push(snapshot);
        }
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
        }
    };
    if project().is_none() {
        return Ok(json!({"ok":false,"code":"NOT_FOUND"}));
    }
    let outcome = PresenceReads::new(&runtime.data_home).mark(
        &mark.entity_id,
        &mark.completion_id,
        &mark.operation_id,
        || {
            project().is_some_and(|projection| {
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
    fn presence_refreshes_a_cached_turn_when_committed_history_changes() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("conversations");
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(
            directory.join("index.jsonl"),
            "{\"id\":\"chat\",\"messageCount\":1,\"contentRevision\":1}\n",
        )
        .unwrap();
        let body = directory.join("chat.jsonl");
        let history = ConversationStore::new(temp.path());
        let presence = Presence::new();
        let write_turn = |completed| {
            let row = json!({
                "id": "one", "kind": "agent_turn", "role": "assistant", "turnId": "turn-one",
                "createdAt": "2026-12-07T00:00:00Z",
                "meta": {"diagnosticTiming": {"completedForPresence": completed}}
            });
            std::fs::write(&body, format!("{row}\n")).unwrap();
        };
        let read = || presence.recent_turn_completion("bot", &history, "chat");

        write_turn(false);
        assert_eq!(read(), None);
        assert!(
            presence
                .queue
                .lock()
                .unwrap()
                .recent_turns
                .contains_key("bot")
        );
        write_turn(true);
        let time = parse_iso_ms("2026-12-07T00:00:00Z").unwrap();
        assert_eq!(read(), Some(("turn:turn-one".into(), time)));
        assert_eq!(read(), Some(("turn:turn-one".into(), time)));
        std::fs::write(&body, "invalid history\n").unwrap();
        assert_eq!(read(), None);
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

        presence.apply("bot", Some(observation(PresenceState::Working, 1)));
        assert_eq!(
            presence.notifications(at).0[0].state,
            PresenceState::Working
        );

        presence.apply("bot", Some(observation(PresenceState::Working, 2)));
        let (pending, next) = presence.notifications(offset(20));
        assert!(pending.is_empty());
        assert_eq!(next, Some(offset(250)));

        presence.apply("bot", Some(observation(PresenceState::NeedsYou, 2)));
        let (urgent, _) = presence.notifications(offset(21));
        assert_eq!(urgent[0].state, PresenceState::NeedsYou);

        presence.apply("bot", Some(observation(PresenceState::Blocked, 2)));
        assert_eq!(
            presence.notifications(offset(22)).0[0].state,
            PresenceState::Blocked
        );

        presence.apply("bot", Some(observation(PresenceState::Working, 3)));
        assert!(presence.notifications(offset(271)).0.is_empty());
        let (ordinary, _) = presence.notifications(offset(272));
        assert_eq!(ordinary[0].state, PresenceState::Working);
        presence.apply("bot", Some(observation(PresenceState::Working, 3)));
        assert!(presence.notifications(offset(600)).0.is_empty());

        presence.apply("bot", None);
        assert!(presence.snapshot_for("bot").is_none());
        assert_eq!(
            presence.notifications(offset(601)).0[0].state,
            PresenceState::Idle
        );
    }
}
