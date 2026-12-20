use super::{RemoteAccess, store};
use crate::server::ServerContext;
use peer_client_core::{
    ApprovalProjection, ApprovalTicket, BotProjection, ConversationMessage, ConversationProjection,
    D3Change, D3Delta, D3Entity, D3Event, D3Snapshot, Error, LedgerEntry, LedgerSnapshot,
    MatterLink, MatterProjection, PushEnvelope, PushSummary, RemoteResponse, Result, RiskLevel,
    RuntimeHealth, encrypt_push_envelope,
};
use peer_protocol::{DecimalAmount, model_pricing::CostBasis, runtime_manifest::RuntimePoolState};
use peer_store::{
    ApprovalStore,
    usage_index::{Filter, Source, UsageIndex},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

const JOURNAL_FILE: &str = "remote-access-projection.json";
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_WIRE_BYTES: usize = 4 * 1024 * 1024;
const PAGE_WIRE_BYTES: usize = 1024 * 1024;
const MAX_EVENTS: usize = 512;
const PAGE_EVENTS: usize = 64;
const PUSH_LIMIT: usize = 32;

#[derive(Default, Clone, Serialize, Deserialize)]
struct JournalState {
    seq: u64,
    entities: BTreeMap<String, D3Entity>,
    events: VecDeque<D3Event>,
    pushes: BTreeMap<Uuid, VecDeque<PushEnvelope>>,
}

pub(super) struct Journal {
    path: PathBuf,
    state: Option<JournalState>,
    refresh_at: Option<Instant>,
}

impl Journal {
    pub(super) fn open(home: &Path) -> Self {
        let path = home.join(JOURNAL_FILE);
        let state = match store::private_read(&path, MAX_FILE_BYTES) {
            Ok(bytes) => serde_json::from_slice(&bytes).ok(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Some(JournalState::default())
            }
            Err(_) => None,
        };
        Self {
            path,
            state,
            refresh_at: None,
        }
    }

    fn commit(&mut self, state: JournalState) -> Result<()> {
        let bytes =
            zeroize::Zeroizing::new(serde_json::to_vec(&state).map_err(|_| Error::Invalid)?);
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(Error::Conflict);
        }
        store::private_write(&self.path, &bytes).map_err(|_| Error::Offline)?;
        self.state = Some(state);
        Ok(())
    }

    fn response(&self, since: Option<u64>) -> Result<RemoteResponse> {
        let state = self.state.as_ref().ok_or(Error::Offline)?;
        let floor = state
            .events
            .front()
            .map_or(state.seq, |first| first.event_seq - 1);
        if let Some(since) = since.filter(|value| *value >= floor && *value > 0) {
            if since > state.seq {
                return Err(Error::Conflict);
            }
            let events: Vec<_> = state
                .events
                .iter()
                .filter(|event| event.event_seq > since)
                .take(PAGE_EVENTS)
                .cloned()
                .collect();
            let event_seq = events.last().map_or(since, |event| event.event_seq);
            return Ok(RemoteResponse::Delta(D3Delta {
                since_event_seq: since,
                event_seq,
                events,
                more: event_seq < state.seq,
            }));
        }
        self.snapshot_page(state.seq, 0)
    }

    pub(super) fn snapshot_page(&self, event_seq: u64, offset: u64) -> Result<RemoteResponse> {
        let state = self.state.as_ref().ok_or(Error::Offline)?;
        let offset = usize::try_from(offset).map_err(|_| Error::Invalid)?;
        if state.seq != event_seq || offset > state.entities.len() {
            return Err(Error::Conflict);
        }
        let mut entities = Vec::new();
        let mut bytes = 128;
        for entity in state.entities.values().skip(offset) {
            let size = serde_json::to_vec(entity)
                .map_err(|_| Error::Invalid)?
                .len()
                + 1;
            if !entities.is_empty() && bytes + size > PAGE_WIRE_BYTES {
                break;
            }
            if size > PAGE_WIRE_BYTES {
                return Err(Error::Conflict);
            }
            bytes += size;
            entities.push(entity.clone());
        }
        let next = offset + entities.len();
        Ok(RemoteResponse::Snapshot(D3Snapshot {
            event_seq,
            entities,
            next_offset: (next < state.entities.len()).then_some(next as u64),
        }))
    }
}

impl RemoteAccess {
    pub(super) async fn refresh_projection(&self, force: bool) -> Result<()> {
        let mut journal = self.projection.lock().await;
        if !force
            && journal
                .refresh_at
                .is_some_and(|at| at.elapsed() < Duration::from_millis(100))
        {
            return Ok(());
        }
        let core = self.core()?;
        let ctx = core.context_for_client(0);
        let now = self.now();
        let next = tokio::task::spawn_blocking(move || collect(&ctx, now))
            .await
            .map_err(|_| Error::Offline)??;
        let current = journal.state.as_ref().ok_or(Error::Offline)?;
        let mut changes = Vec::new();
        for key in current
            .entities
            .keys()
            .filter(|key| !next.contains_key(*key))
        {
            changes.push((D3Change::Remove(key.clone()), None));
        }
        for (key, entity) in &next {
            let previous = current.entities.get(key);
            if previous != Some(entity) {
                changes.push((
                    D3Change::Upsert(Box::new(entity.clone())),
                    wakeup(&self.host_id, previous, entity),
                ));
            }
        }
        let subscriptions: BTreeMap<_, _> = self
            .store
            .read()?
            .devices
            .iter()
            .filter(|device| device.push_subscription.is_some())
            .filter_map(|device| Some((device.push_registration?, device.grant.clone())))
            .collect();
        if !changes.is_empty()
            || current
                .pushes
                .keys()
                .any(|id| !subscriptions.contains_key(id))
        {
            let mut state = current.clone();
            state.pushes.retain(|id, _| subscriptions.contains_key(id));
            for (change, notification) in changes {
                state.seq = state.seq.checked_add(1).ok_or(Error::Conflict)?;
                state.events.push_back(D3Event {
                    event_seq: state.seq,
                    change,
                });
                if let Some(summary) = notification {
                    for (id, grant) in &subscriptions {
                        let envelope = encrypt_push_envelope(&grant.push_key(), &summary)?;
                        let queue = state.pushes.entry(*id).or_default();
                        queue.push_back(PushEnvelope {
                            event_seq: state.seq,
                            encrypted_envelope: envelope,
                        });
                        if queue.len() > PUSH_LIMIT {
                            queue.pop_front();
                        }
                    }
                }
            }
            state.entities = next;
            while state.events.len() > MAX_EVENTS {
                state.events.pop_front();
            }
            journal.commit(state)?;
        }
        journal.refresh_at = Some(Instant::now());
        Ok(())
    }

    pub(super) async fn sync_projection(&self, since: Option<u64>) -> Result<RemoteResponse> {
        self.refresh_projection(since.is_none()).await?;
        let reply = self.projection.lock().await.response(since)?;
        if serde_json::to_vec(&reply)
            .map_err(|_| Error::Invalid)?
            .len()
            > MAX_WIRE_BYTES
        {
            return Err(Error::Conflict);
        }
        Ok(reply)
    }

    pub(super) async fn push_envelopes(&self, id: Uuid, since: u64) -> Result<Vec<PushEnvelope>> {
        self.refresh_projection(false).await?;
        let journal = self.projection.lock().await;
        Ok(journal
            .state
            .as_ref()
            .ok_or(Error::Offline)?
            .pushes
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|row| row.event_seq > since)
            .cloned()
            .collect())
    }

    pub(super) fn has_push_subscriptions(&self) -> bool {
        self.store.read().is_ok_and(|state| {
            state.config.enabled
                && state
                    .devices
                    .iter()
                    .any(|device| device.push_subscription.is_some())
        })
    }
}

fn wakeup(host: &str, previous: Option<&D3Entity>, entity: &D3Entity) -> Option<PushSummary> {
    match entity {
        D3Entity::Approval(row) if previous.is_none() => Some(PushSummary::HighRiskApproval {
            host_id: host.to_owned(),
            ticket_id: row.ticket.approval_ticket_id.clone(),
        }),
        D3Entity::Matter(row)
            if matches!(row.status.as_str(), "delivered" | "waiting" | "blocked")
                && !matches!(previous, Some(D3Entity::Matter(previous)) if row.status == previous.status) =>
        {
            Some(PushSummary::Matter {
                host_id: host.to_owned(),
                matter_id: row.matter_id.clone(),
                summary: String::new(),
            })
        }
        _ => None,
    }
}

fn collect(ctx: &Arc<ServerContext>, now: u64) -> Result<BTreeMap<String, D3Entity>> {
    let home = &ctx.config.data_home;
    let host = ctx.project_host.host();
    let bots =
        crate::project_bot_read::handle_bot_list(ctx, json!({})).map_err(|_| Error::Offline)?;
    let mut entities = BTreeMap::new();
    let mut insert = |entity: D3Entity| {
        entities.insert(entity.key(), entity);
    };
    let approvals = ApprovalStore::new(home);
    for bot in rows(&bots["items"]) {
        let Some(workspace) = bot["workspaceId"].as_str() else {
            continue;
        };
        let profile = &bot["profile"];
        let conversation = owned_text(&bot["logicalConversationId"]);
        insert(D3Entity::Bot(BotProjection {
            workspace_id: workspace.into(),
            name: text(&profile["displayName"]).to_owned(),
            status: text(&bot["state"]).to_owned(),
            conversation_id: conversation.clone(),
        }));
        let activity = host
            .runner()
            .activity_for(workspace)
            .filter(|active| active.finished_at.is_none());
        if let Some(id) = conversation.as_deref()
            && let Ok(thread) = host.direct_thread_projection(workspace, Some(id))
        {
            insert(D3Entity::Conversation(ConversationProjection {
                workspace_id: workspace.into(),
                conversation_id: id.into(),
                title: text(&profile["displayName"]).to_owned(),
                runtime_state: text(&thread["runtimeState"]).to_owned(),
                locked_runtime: serde_json::from_value(thread["lockedRuntime"].clone()).ok(),
                handoff_destination_id: owned_text(&thread["handoffDestinationId"]),
                active_turn_id: activity
                    .as_ref()
                    .filter(|active| active.conversation_id == id)
                    .map(|active| active.turn_id.clone()),
                active_run_id: activity
                    .as_ref()
                    .filter(|active| active.conversation_id == id)
                    .map(|active| {
                        active
                            .work_id
                            .clone()
                            .unwrap_or_else(|| active.turn_id.clone())
                    }),
            }));
            let page = host
                .directory()
                .read_interactions(workspace, 500, None)
                .map_err(|_| Error::Offline)?;
            for row in page.messages.iter().filter(|r| r["conversationId"] == id) {
                if let Some(message) = public_message(row, id, workspace) {
                    insert(D3Entity::Message(message));
                }
            }
        }
        for row in approvals
            .list(Some(workspace), None)
            .map_err(|_| Error::Offline)?
        {
            // The approval store can publish before the host has fenced the
            // prepared tool. Only advertise a live, actionable foreground ticket.
            if ApprovalStore::is_project_turn(&row)
                && let Some(l) = conversation.as_deref()
                && row["conversationId"] == l
                && !peer_store::matter::v10::MatterKernelV10::open_live(home)
                    .and_then(|k| {
                        k.approval_live(
                            workspace,
                            l,
                            text(&row["turnId"]),
                            text(&row["approvalId"]),
                            chrono::Utc::now().timestamp_millis(),
                        )
                    })
                    .map_err(|_| Error::Offline)?
            {
                continue;
            }
            if let Some(row) = approval_projection(&row, now) {
                insert(D3Entity::Approval(row));
            }
        }
        for matter in matters(home, workspace)? {
            insert(D3Entity::Matter(matter));
        }
    }
    insert(D3Entity::Ledger(ledger(home)?));
    let pool = peer_runtime::harness::RuntimePool::global().status(home);
    let runtime = peer_runtime::manifest::RuntimeInstanceStore::new(home)
        .list()
        .map_err(|_| Error::Offline)?;
    for instance in runtime.instances {
        let instance = instance.settings;
        let slots = || {
            pool.slots
                .iter()
                .filter(|slot| slot.instance_id == instance.instance_id)
        };
        insert(D3Entity::Runtime(RuntimeHealth {
            instance_id: instance.instance_id.clone(),
            manifest_id: instance.manifest_id.clone(),
            kind: peer_runtime::manifest::ManifestCatalog::get(&instance.manifest_id).map(
                |manifest| match manifest.transport {
                    peer_protocol::runtime_manifest::RuntimeTransport::PeerNative => {
                        peer_client_core::RuntimeKind::Peer
                    }
                    peer_protocol::runtime_manifest::RuntimeTransport::CodexAppServer => {
                        peer_client_core::RuntimeKind::Codex
                    }
                    peer_protocol::runtime_manifest::RuntimeTransport::ClaudeStreamJson => {
                        peer_client_core::RuntimeKind::ClaudeCode
                    }
                    peer_protocol::runtime_manifest::RuntimeTransport::AcpStdio => {
                        peer_client_core::RuntimeKind::Acp
                    }
                },
            ),
            enabled: instance.enabled,
            busy_processes: slots()
                .filter(|slot| slot.state == RuntimePoolState::Busy)
                .count() as u64,
            idle_processes: slots()
                .filter(|slot| slot.state == RuntimePoolState::Idle)
                .count() as u64,
        }));
    }
    Ok(entities)
}

pub(super) fn approval_projection(row: &Value, now: u64) -> Option<ApprovalProjection> {
    let workspace_id = owned_text(&row["workspaceId"])?;
    let approval_ticket_id = owned_text(&row["approvalId"])?;
    let expires_at_ms = row["deadlineAt"]
        .as_str()
        .and_then(peer_project_agent::parse_iso_ms)
        .and_then(|time| u64::try_from(time).ok())?;
    if row["state"] != "open" || now >= expires_at_ms || approval_ticket_id.len() > 128 {
        return None;
    }
    // Anything without a recognized server-authored read-only classification
    // is high risk. Tool parameters and scopes never enter the sync response.
    let risk_level = match row["capabilityId"].as_str() {
        Some("local.file.read" | "local.file.search" | "local.web.fetch") => RiskLevel::Low,
        _ => RiskLevel::High,
    };
    let bytes = serde_json::to_vec(row).ok()?;
    let revision = Sha256::digest(bytes);
    let param_hash =
        Sha256::digest(serde_json::to_vec(&(&row["argsDigest"], &row["approvalScope"])).ok()?)
            .into();
    let eligible_for_standing_grant = risk_level != RiskLevel::High
        && rows(&row["allowedDecisions"]).any(|decision| decision == "allow_always");
    Some(ApprovalProjection {
        workspace_id,
        approval_revision: format!("{revision:x}"),
        ticket: ApprovalTicket {
            approval_ticket_id,
            param_hash,
            risk_level,
            eligible_for_standing_grant,
            expires_at_ms,
            summary: if risk_level == RiskLevel::High {
                "High-risk approval"
            } else {
                "Read-only approval"
            }
            .into(),
        },
    })
}

fn matters(home: &Path, workspace: &str) -> Result<Vec<MatterProjection>> {
    use peer_project_agent::matter::{DetailPage, ListPage, MatterService};

    let service = MatterService::new(home);
    let mut matters = BTreeMap::new();
    let mut page = ListPage {
        limit: Some(100),
        ..Default::default()
    };
    let mut needs_you = true;
    let mut active = true;
    let mut recent_delivered = true;
    while needs_you || active {
        let reply = service.list(workspace, &page).map_err(|_| Error::Offline)?;
        for row in [
            ("needsYou", needs_you),
            ("active", active),
            ("delivered", recent_delivered),
        ]
        .into_iter()
        .filter(|(_, read)| *read)
        .flat_map(|(field, _)| rows(&reply[field]))
        {
            let Some(id) = row["matterId"].as_str() else {
                continue;
            };
            let detail = service
                .get(
                    workspace,
                    id,
                    &DetailPage {
                        activity_limit: Some(1),
                        ..Default::default()
                    },
                )
                .map_err(|_| Error::Offline)?;
            let doc = &detail["matter"];
            let active_run = rows(&detail["runs"]).find(|run| {
                matches!(
                    run["state"].as_str(),
                    Some("running" | "waiting" | "blocked" | "stopping")
                )
            });

            matters.insert(
                id.to_owned(),
                MatterProjection {
                    workspace_id: workspace.into(),
                    matter_id: id.into(),
                    title: text(&row["title"]).into(),
                    status: text(&row["status"]).into(),
                    revision: row["revision"].as_u64().unwrap_or_default(),
                    waiting_reason: owned_text(&row["waitReason"]),
                    blockers: [&row["waitReason"], &row["cancelReason"]]
                        .into_iter()
                        .filter_map(owned_text)
                        .collect(),
                    external_links: rows(&doc["externalLinks"])
                        .filter_map(|link| {
                            let url = owned_text(&link["url"])?;
                            let endpoint = url::Url::parse(&url).ok()?;
                            if !matches!(endpoint.scheme(), "https" | "http")
                                || !endpoint.username().is_empty()
                                || endpoint.password().is_some()
                            {
                                return None;
                            }
                            Some(MatterLink {
                                title: owned_text(&link["title"]).unwrap_or_default(),
                                url,
                            })
                        })
                        .collect(),
                    active_session_id: active_run.and_then(|run| owned_text(&run["sessionId"])),
                    active_attempt_id: active_run.and_then(|run| owned_text(&run["attemptId"])),
                    lifecycle_state: owned_text(&row["lifecycleState"]),
                    waiting_on: owned_text(&row["waitingOn"]),
                    latest_report_path: owned_text(&row["latestReportArtifact"]["relativePath"]),
                    diff_summary: (!row["diffSummary"].is_null())
                        .then(|| row["diffSummary"].to_string()),
                    presentation: serde_json::from_value(doc["presentation"].clone())
                        .ok()
                        .or_else(|| serde_json::from_value(row["presentation"].clone()).ok()),
                },
            );
        }
        recent_delivered = false;
        page.active_cursor = owned_text(&reply["activeCursor"]);
        page.needs_you_cursor = owned_text(&reply["needsYouCursor"]);
        active &= page.active_cursor.is_some();
        needs_you &= page.needs_you_cursor.is_some();
    }
    Ok(matters.into_values().collect())
}

fn ledger(home: &Path) -> Result<LedgerSnapshot> {
    use chrono::{Duration, Utc};

    let date = Utc::now().date_naive();
    let bound = |days| {
        (date + Duration::days(days))
            .format("%Y-%m-%dT00:00:00Z")
            .to_string()
    };
    let mut index = UsageIndex::open(home).map_err(|_| Error::Offline)?;
    let mut read = |days| {
        let filter = Filter {
            from: Some(bound(days)),
            until: Some(bound(1)),
            ..Default::default()
        };
        index
            .refresh_for_query(home, Source::Peer, &filter)
            .map_err(|_| Error::Offline)?;
        let page = index
            .page(Source::Peer, &filter)
            .map_err(|_| Error::Offline)?;
        let mut entries = Vec::new();
        for (field, basis) in [
            ("apiActualByCurrency", CostBasis::ApiActual),
            (
                "subscriptionEquivalentByCurrency",
                CostBasis::SubscriptionEquivalent,
            ),
        ] {
            for (currency, raw) in page["totals"][field].as_object().into_iter().flatten() {
                let amount = raw
                    .as_number()
                    .and_then(DecimalAmount::from_number)
                    .ok_or(Error::Invalid)?;
                entries.push(LedgerEntry {
                    currency: currency.clone(),
                    amount,
                    cost_basis: basis,
                });
            }
        }
        Ok::<_, Error>(entries)
    };
    Ok(LedgerSnapshot {
        today: read(0)?,
        trailing_30_days: read(-29)?,
    })
}

fn public_message(row: &Value, conversation: &str, workspace: &str) -> Option<ConversationMessage> {
    let role = row["role"]
        .as_str()
        .filter(|role| matches!(*role, "user" | "assistant"))?;
    let body = row["text"].as_str().or_else(|| row["content"].as_str())?;
    if body.is_empty() {
        return None;
    }
    let created_at_ms = row["createdAt"]
        .as_str()
        .and_then(peer_project_agent::parse_iso_ms)
        .and_then(|ms| u64::try_from(ms).ok())
        .unwrap_or_default();
    let mut limit = body.len().min(8192);
    while !body.is_char_boundary(limit) {
        limit -= 1;
    }
    Some(ConversationMessage {
        conversation_id: conversation.to_owned(),
        created_at_ms,
        message: peer_client_core::Message {
            bot_id: workspace.to_owned(),
            message_id: row["id"].as_str()?.to_owned(),
            author: role.to_owned(),
            text: body[..limit].to_owned(),
        },
    })
}

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}
fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
fn owned_text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

/// The paired device names only its workspace. Resolve registration and L
/// locally, then use the same authorized read paths as the desktop.
pub(super) fn logical_snapshot(
    ctx: &ServerContext,
    workspace: String,
    sources: Vec<peer_client_core::LegacySource>,
    cursor: Option<String>,
) -> std::result::Result<peer_client_core::LogicalSnapshotV2, crate::RpcError> {
    use crate::{RpcError, vnext_projection::live};
    use peer_client_core::{
        LegacyAnchor, LegacyIdMapping, LegacySource, LogicalConversationProjectionV2,
        LogicalSnapshotV2,
    };
    let invalid = || RpcError::invalid_params("Invalid logical snapshot request");
    if !peer_project_agent::is_valid_workspace_id(&workspace)
        || sources.len() > 32
        || cursor.as_ref().is_some_and(|s| s.len() > 128)
    {
        return Err(invalid());
    }
    let host = ctx.project_host.host();
    let bot = host
        .profiles()
        .read(&workspace)
        .filter(|p| p.is_active() && p.workspace_id == workspace)
        .and_then(|p| p.registration_id)
        .ok_or_else(invalid)?;
    let home = &ctx.config.data_home;
    let kernel = peer_store::matter::v10::MatterKernelV10::open_live(home)
        .map_err(|_| RpcError::internal_error("Projection unavailable"))?;
    let logical = kernel
        .logical_for_bot(&workspace, &bot)
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    let mut query = json!({"workspaceId":workspace,"logicalConversationId":logical,"botId":bot,"locale":"en","limit":64});
    if let Some(cursor) = cursor {
        query["cursor"] = cursor.into();
    }
    let projection: LogicalConversationProjectionV2 =
        serde_json::from_value(live::read(ctx, query)?).map_err(|_| invalid())?;
    let mut legacy_map = projection
        .items
        .iter()
        .map(|m| LegacyIdMapping {
            source: LegacySource::Matter {
                matter_id: m.matter_id.clone(),
            },
            target: LegacyAnchor::Matter {
                matter_id: m.matter_id.clone(),
            },
        })
        .collect::<Vec<_>>();
    for source in sources {
        let LegacySource::Message {
            conversation_id,
            message_id,
        } = &source
        else {
            continue;
        };
        let p = json!({"workspaceId":workspace,"botId":bot,"logicalConversationId":logical,"sourceConversationId":conversation_id,"matterId":conversation_id,"messageId":message_id,"limit":1});
        let target = match live::history(ctx, p.clone(), false) {
            Ok(v) if v["logicalConversationId"] == logical => LegacyAnchor::Timeline {
                seq: v["seq"].as_u64().ok_or_else(invalid)?,
                anchor: v["messageId"].as_str().ok_or_else(invalid)?.into(),
            },
            Err(e) if e.code == -32004 => {
                let Ok(v) = live::history(ctx, p, true) else {
                    continue;
                };
                if !rows(&v["messages"]).any(|m| m["id"] == *message_id) {
                    continue;
                }
                LegacyAnchor::Archive {
                    matter_id: conversation_id.clone(),
                }
            }
            Err(e) => return Err(e),
            _ => continue,
        };
        legacy_map.push(LegacyIdMapping { source, target });
    }
    Ok(LogicalSnapshotV2 {
        workspace_id: workspace,
        projection,
        legacy_map,
    })
}
