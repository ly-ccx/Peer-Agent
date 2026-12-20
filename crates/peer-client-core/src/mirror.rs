mod logical;
use crate::{
    ApprovalReceipt, ApprovalTicket, D3Change, D3Delta, D3Entity, D3Snapshot, Error, Result,
    pairing::{decode, encode},
    valid_id,
};
pub use logical::*;
use peer_protocol::{DecimalAmount, model_pricing::CostBasis, model_pricing::valid_currency};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path, sync::Mutex, time::Duration};
use uuid::Uuid;

const MAX_MESSAGES_PER_BOT: usize = 500;
const MAX_BATCH_EVENTS: usize = 1000;
const MAX_PROJECTION_BYTES: usize = 1024 * 1024;
const MAX_MUTATION_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Message {
    pub bot_id: String,
    pub message_id: String,
    pub author: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Projection {
    pub id: String,
    pub title: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<peer_protocol::projection::MatterPresentationV1>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectionKind {
    Colleague,
    Conversation,
    Artifact,
    Diff,
    Matter,
    Runtime,
}

impl ProjectionKind {
    const fn key(self) -> &'static str {
        match self {
            Self::Colleague => "colleague",
            Self::Conversation => "conversation",
            Self::Artifact => "artifact",
            Self::Diff => "diff",
            Self::Matter => "matter",
            Self::Runtime => "runtime",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerEntry {
    pub currency: String,
    pub cost_basis: CostBasis,
    pub amount: DecimalAmount,
}

impl LedgerEntry {
    pub fn is_subscription_equivalent(&self) -> bool {
        self.cost_basis == CostBasis::SubscriptionEquivalent
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerSnapshot {
    /// The host already applied its accounting rules and period boundaries.
    pub today: Vec<LedgerEntry>,
    pub trailing_30_days: Vec<LedgerEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ProjectionEvent {
    Message(Message),
    Upsert {
        kind: ProjectionKind,
        value: Projection,
    },
    Remove {
        kind: ProjectionKind,
        id: String,
    },
    ApprovalOpened(ApprovalTicket),
    ApprovalResolved {
        ticket_id: String,
        receipt: ApprovalReceipt,
    },
    Ledger(LedgerSnapshot),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Event {
    pub event_seq: u64,
    pub change: ProjectionEvent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncCursor {
    pub host_id: String,
    pub last_seen_seq: u64,
    pub last_synced_at_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hosted<T> {
    pub host_id: String,
    pub value: T,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColleaguesTabViewModel {
    pub colleagues: Vec<Hosted<Projection>>,
    pub matters: Vec<Hosted<Projection>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationTabViewModel {
    pub conversations: Vec<Hosted<Projection>>,
    pub messages: Vec<Hosted<Message>>,
    pub artifacts: Vec<Hosted<Projection>>,
    pub diffs: Vec<Hosted<Projection>>,
    pub outbox: Vec<Hosted<Mutation>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedApproval {
    pub ticket_id: String,
    pub receipt: ApprovalReceipt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalsTabViewModel {
    pub pending: Vec<Hosted<ApprovalTicket>>,
    pub resolved: Vec<Hosted<ResolvedApproval>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostsEnginesTabViewModel {
    pub hosts: Vec<SyncCursor>,
    pub runtimes: Vec<Hosted<Projection>>,
    pub host_ledgers: Vec<Hosted<LedgerSnapshot>>,
    pub aggregate: LedgerSnapshot,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MobileSnapshot {
    pub colleagues: ColleaguesTabViewModel,
    pub conversation: ConversationTabViewModel,
    pub approvals: ApprovalsTabViewModel,
    pub hosts_engines: HostsEnginesTabViewModel,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "content", rename_all = "camelCase")]
pub enum MessageInput {
    Text(String),
    Voice(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Mutation {
    pub client_mutation_id: Uuid,
    pub target_id: String,
    pub input: MessageInput,
    pub state: MutationState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum MutationState {
    PendingSend,
    DispatchedUnknown { dispatch_id: Uuid },
    Acknowledged { attempt_id: String },
    Withdrawn,
}

pub struct OfflineMirror {
    db: Mutex<Connection>,
    changes: tokio::sync::watch::Sender<u64>,
}

impl OfflineMirror {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(2))?;
        let journal_mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        if journal_mode != "wal" {
            return Err(Error::Invalid);
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS remote_hosts (
               host_id TEXT PRIMARY KEY, last_seen_seq INTEGER NOT NULL, last_synced_at_ms INTEGER
             );
             CREATE TABLE IF NOT EXISTS remote_messages (
               host_id TEXT NOT NULL, bot_id TEXT NOT NULL, message_id TEXT NOT NULL,
               seq INTEGER NOT NULL, body BLOB NOT NULL, PRIMARY KEY(host_id, bot_id, message_id)
             );
             CREATE INDEX IF NOT EXISTS remote_message_order ON remote_messages(host_id, bot_id, seq DESC);
             CREATE TABLE IF NOT EXISTS remote_projections (
               host_id TEXT NOT NULL, kind TEXT NOT NULL, id TEXT NOT NULL, body BLOB NOT NULL,
               PRIMARY KEY(host_id, kind, id)
             );
             CREATE TABLE IF NOT EXISTS remote_mutations (
               host_id TEXT NOT NULL, id TEXT NOT NULL, target_id TEXT NOT NULL,
               input BLOB NOT NULL, state BLOB NOT NULL, PRIMARY KEY(host_id, id)
             );",
        )?;
        db.execute_batch(logical::SCHEMA)?;
        Ok(Self {
            db: Mutex::new(db),
            changes: tokio::sync::watch::channel(0).0,
        })
    }

    /// Process-local wakeup. Subscribers obtain a new atomic snapshot after each commit.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn changed(&self) {
        self.changes
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    pub fn cursor(&self, host_id: &str) -> Result<SyncCursor> {
        let db = self.db.lock().map_err(|_| Error::Offline)?;
        cursor(&db, host_id)
    }

    pub fn apply_batch(
        &self,
        host_id: &str,
        events: &[Event],
        synced_at_ms: u64,
    ) -> Result<SyncCursor> {
        if !valid_id(host_id) || events.len() > MAX_BATCH_EVENTS {
            return Err(Error::Invalid);
        }
        let mut db = self.db.lock().map_err(|_| Error::Offline)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut cursor = cursor(&tx, host_id)?;
        for event in events {
            if event.event_seq == 0 {
                return Err(Error::Invalid);
            }
            if event.event_seq <= cursor.last_seen_seq {
                continue;
            }
            let expected = cursor.last_seen_seq + 1;
            if event.event_seq != expected {
                return Err(Error::SyncGap { expected });
            }
            project(&tx, host_id, event)?;
            cursor.last_seen_seq = event.event_seq;
        }
        let synced_at_ms = synced_at_ms.max(cursor.last_synced_at_ms.unwrap_or_default());
        tx.execute(
            "INSERT INTO remote_hosts VALUES (?1,?2,?3)
             ON CONFLICT(host_id) DO UPDATE SET last_seen_seq=excluded.last_seen_seq,
               last_synced_at_ms=excluded.last_synced_at_ms",
            params![host_id, cursor.last_seen_seq, synced_at_ms],
        )?;
        tx.commit()?;
        self.changed();
        cursor.last_synced_at_ms = Some(synced_at_ms);
        Ok(cursor)
    }

    pub fn structured_projection(&self, host: Option<&str>) -> Result<Vec<Hosted<D3Entity>>> {
        if host.is_some_and(|host| !valid_id(host)) {
            return Err(Error::Invalid);
        }
        let db = self.db.lock().map_err(|_| Error::Offline)?;
        projections(&db, host, "d3")
    }

    pub fn apply_d3_snapshot(
        &self,
        host: &str,
        snapshot: D3Snapshot,
        now: u64,
    ) -> Result<SyncCursor> {
        self.apply_d3(host, now, |tx, cursor| {
            if snapshot.event_seq < cursor.last_seen_seq {
                return Err(Error::Conflict);
            }
            let stored = projections::<D3Entity>(tx, Some(host), "d3")?;
            for row in stored {
                remove_entity(tx, host, &row.value.key())?;
            }
            for entity in snapshot.entities {
                store_entity(tx, host, &entity)?;
            }
            Ok(snapshot.event_seq)
        })
    }

    pub(crate) fn apply_d3_delta(
        &self,
        host: &str,
        delta: D3Delta,
        now: u64,
    ) -> Result<SyncCursor> {
        self.apply_d3(host, now, |tx, cursor| {
            let mut seq = cursor.last_seen_seq;
            if delta.since_event_seq > seq || delta.events.len() > MAX_BATCH_EVENTS {
                return Err(Error::SyncGap { expected: seq + 1 });
            }
            for event in delta.events {
                if event.event_seq <= seq {
                    continue;
                }
                if event.event_seq != seq + 1 {
                    return Err(Error::SyncGap { expected: seq + 1 });
                }
                match event.change {
                    D3Change::Upsert(entity) => store_entity(tx, host, &entity)?,
                    D3Change::Remove(key) => remove_entity(tx, host, &key)?,
                }
                seq = event.event_seq;
            }
            if delta.event_seq > seq {
                return Err(Error::SyncGap { expected: seq + 1 });
            }
            Ok(seq)
        })
    }

    fn apply_d3(
        &self,
        host: &str,
        now: u64,
        edit: impl FnOnce(&Transaction<'_>, &SyncCursor) -> Result<u64>,
    ) -> Result<SyncCursor> {
        if !valid_id(host) {
            return Err(Error::Invalid);
        }
        let mut db = self.db.lock().map_err(|_| Error::Offline)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut cursor = cursor(&tx, host)?;
        cursor.last_seen_seq = edit(&tx, &cursor)?;
        cursor.last_synced_at_ms = Some(now.max(cursor.last_synced_at_ms.unwrap_or_default()));
        tx.execute(
            "INSERT INTO remote_hosts VALUES (?1,?2,?3)
             ON CONFLICT(host_id) DO UPDATE SET last_seen_seq=excluded.last_seen_seq,
               last_synced_at_ms=excluded.last_synced_at_ms",
            params![host, cursor.last_seen_seq, cursor.last_synced_at_ms],
        )?;
        tx.commit()?;
        self.changed();
        Ok(cursor)
    }

    pub fn archive_approval(
        &self,
        host_id: &str,
        ticket_id: &str,
        receipt: &ApprovalReceipt,
    ) -> Result<()> {
        let mut db = self.db.lock().map_err(|_| Error::Offline)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        archive_approval(&tx, host_id, ticket_id, receipt)?;
        tx.commit()?;
        self.changed();
        Ok(())
    }

    pub fn ticket(&self, host_id: &str, ticket_id: &str) -> Result<Option<ApprovalTicket>> {
        let db = self.db.lock().map_err(|_| Error::Offline)?;
        cached(&db, host_id, "pending", ticket_id)
    }

    /// Re-enqueuing the same ID returns its current state. Reusing it for other input fails.
    pub fn enqueue(
        &self,
        host_id: &str,
        id: Uuid,
        target_id: &str,
        input: MessageInput,
    ) -> Result<Mutation> {
        let len = match &input {
            MessageInput::Text(text) => text.len(),
            MessageInput::Voice(bytes) => bytes.len(),
        };
        if !valid_id(host_id)
            || !valid_id(target_id)
            || len == 0
            || len > MAX_MUTATION_BYTES
            || id.is_nil()
        {
            return Err(Error::Invalid);
        }
        let mut db = self.db.lock().map_err(|_| Error::Offline)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO remote_mutations VALUES (?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",
            params![
                host_id,
                id.to_string(),
                target_id,
                encode(&input)?,
                encode(&MutationState::PendingSend)?
            ],
        )?;
        let current = mutation(&tx, host_id, id)?;
        if current.input != input || current.target_id != target_id {
            return Err(Error::Conflict);
        }
        tx.commit()?;
        self.changed();
        Ok(current)
    }

    pub(crate) fn mutations(&self, host: &str, state: &MutationState) -> Result<Vec<Uuid>> {
        let db = self.db.lock().map_err(|_| Error::Offline)?;
        let mut statement = db.prepare(
            "SELECT id FROM remote_mutations WHERE host_id=?1 AND state=?2 ORDER BY rowid",
        )?;
        let ids =
            statement.query_map(params![host, encode(state)?], |row| row.get::<_, String>(0))?;
        ids.map(|id| Uuid::parse_str(&id?).map_err(|_| Error::Invalid))
            .collect()
    }

    pub fn withdraw_pending_mutation(&self, host: &str, id: Uuid) -> Result<()> {
        self.update_mutation(host, id, |state| match state {
            MutationState::PendingSend | MutationState::Withdrawn => Ok(MutationState::Withdrawn),
            _ => Err(Error::Conflict),
        })?;
        Ok(())
    }

    /// Claim before writing bytes to the socket. A crash or ambiguous response
    /// preserves this dispatch for reconciliation and prevents automatic replay.
    pub fn begin_dispatch(&self, host: &str, id: Uuid, dispatch_id: Uuid) -> Result<Mutation> {
        if dispatch_id.is_nil() {
            return Err(Error::Invalid);
        }
        self.update_mutation(host, id, |state| {
            if state == &MutationState::PendingSend {
                Ok(MutationState::DispatchedUnknown { dispatch_id })
            } else {
                Err(Error::Conflict)
            }
        })
    }

    pub fn reconcile_dispatch(
        &self,
        host: &str,
        id: Uuid,
        dispatch_id: Uuid,
        receipt: DispatchReceipt,
    ) -> Result<Mutation> {
        self.update_mutation(host, id, |state| {
            if state != &(MutationState::DispatchedUnknown { dispatch_id }) {
                if let DispatchReceipt::Acknowledged { attempt_id } = &receipt
                    && state
                        == &(MutationState::Acknowledged {
                            attempt_id: attempt_id.clone(),
                        })
                {
                    return Ok(state.clone());
                }
                return Err(Error::Conflict);
            }
            match receipt {
                DispatchReceipt::Acknowledged { attempt_id } if valid_id(&attempt_id) => {
                    Ok(MutationState::Acknowledged { attempt_id })
                }
                DispatchReceipt::NeverAdmitted => Ok(MutationState::PendingSend),
                _ => Err(Error::Invalid),
            }
        })
    }

    fn update_mutation(
        &self,
        host: &str,
        id: Uuid,
        update: impl FnOnce(&MutationState) -> Result<MutationState>,
    ) -> Result<Mutation> {
        let mut db = self.db.lock().map_err(|_| Error::Offline)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut current = mutation(&tx, host, id)?;
        current.state = update(&current.state)?;
        tx.execute(
            "UPDATE remote_mutations SET state=?3 WHERE host_id=?1 AND id=?2",
            params![host, id.to_string(), encode(&current.state)?],
        )?;
        tx.commit()?;
        self.changed();
        Ok(current)
    }

    /// A transaction provides a single snapshot across all four views, including
    /// when another process commits receive batches on the same WAL database.
    pub fn snapshot(&self, host: Option<&str>) -> Result<MobileSnapshot> {
        if host.is_some_and(|host| !valid_id(host)) {
            return Err(Error::Invalid);
        }
        let mut db = self.db.lock().map_err(|_| Error::Offline)?;
        let tx = db.transaction()?;
        let objects = |kind: ProjectionKind| projections(&tx, host, kind.key());
        let colleagues = ColleaguesTabViewModel {
            colleagues: objects(ProjectionKind::Colleague)?,
            matters: objects(ProjectionKind::Matter)?,
        };
        let conversation = ConversationTabViewModel {
            conversations: objects(ProjectionKind::Conversation)?,
            messages: hosted_rows(
                &tx,
                "SELECT host_id, body FROM remote_messages WHERE (?1 IS NULL OR host_id=?1) ORDER BY host_id,bot_id,seq",
                host,
            )?,
            artifacts: objects(ProjectionKind::Artifact)?,
            diffs: objects(ProjectionKind::Diff)?,
            outbox: outbox(&tx, host)?,
        };
        let approvals = ApprovalsTabViewModel {
            pending: projections(&tx, host, "pending")?,
            resolved: projections::<(String, ApprovalReceipt)>(&tx, host, "resolved")?
                .into_iter()
                .map(|row| Hosted {
                    host_id: row.host_id,
                    value: ResolvedApproval {
                        ticket_id: row.value.0,
                        receipt: row.value.1,
                    },
                })
                .collect(),
        };
        let host_ledgers = projections::<LedgerSnapshot>(&tx, host, "ledger")?;
        let hosts_engines = HostsEnginesTabViewModel {
            hosts: sync_hosts(&tx, host)?,
            runtimes: objects(ProjectionKind::Runtime)?,
            aggregate: LedgerSnapshot {
                today: sum_ledger(host_ledgers.iter().flat_map(|row| &row.value.today))?,
                trailing_30_days: sum_ledger(
                    host_ledgers
                        .iter()
                        .flat_map(|row| &row.value.trailing_30_days),
                )?,
            },
            host_ledgers,
        };
        tx.commit()?;
        Ok(MobileSnapshot {
            colleagues,
            conversation,
            approvals,
            hosts_engines,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DispatchReceipt {
    Acknowledged {
        attempt_id: String,
    },
    /// Only a positive authoritative non-admission receipt permits another send.
    NeverAdmitted,
}

fn cursor(db: &Connection, host: &str) -> Result<SyncCursor> {
    let (last_seen_seq, last_synced_at_ms) = db
        .query_row(
            "SELECT last_seen_seq,last_synced_at_ms FROM remote_hosts WHERE host_id=?1",
            [host],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .unwrap_or((0, None));
    Ok(SyncCursor {
        host_id: host.into(),
        last_seen_seq,
        last_synced_at_ms,
    })
}

fn legacy_projection(entity: &D3Entity) -> (&str, &str, &str, &str) {
    match entity {
        D3Entity::Bot(row) => ("colleague", &row.workspace_id, &row.name, &row.status),
        D3Entity::Conversation(row) => (
            "conversation",
            &row.conversation_id,
            &row.title,
            &row.runtime_state,
        ),
        D3Entity::Matter(row) => (
            "matter",
            &row.matter_id,
            &row.title,
            row.presentation
                .as_ref()
                .map(|p| p.badge_label.zh.as_str())
                .unwrap_or(&row.status),
        ),
        D3Entity::Message(row) => ("message", &row.message.message_id, "", ""),
        D3Entity::Runtime(row) => (
            "runtime",
            &row.instance_id,
            &row.instance_id,
            &row.manifest_id,
        ),
        D3Entity::Approval(row) => ("pending", &row.ticket.approval_ticket_id, "", ""),
        D3Entity::Ledger(_) => ("ledger", "ledger", "", ""),
    }
}

fn store_entity(tx: &Transaction<'_>, host: &str, entity: &D3Entity) -> Result<()> {
    let (kind, id, title, detail) = legacy_projection(entity);
    match entity {
        D3Entity::Message(row) => {
            tx.execute(
                "INSERT INTO remote_messages VALUES (?1,?2,?3,?4,?5)
                 ON CONFLICT(host_id,bot_id,message_id) DO UPDATE SET body=excluded.body,seq=excluded.seq",
                params![host, row.message.bot_id, row.message.message_id, row.created_at_ms, bounded(&row.message)?],
            )?;
        }
        D3Entity::Approval(row) => cache(tx, host, kind, id, &row.ticket)?,
        D3Entity::Ledger(row) => cache(tx, host, kind, id, row)?,
        _ => cache(
            tx,
            host,
            kind,
            id,
            &Projection {
                id: id.to_owned(),
                title: title.to_owned(),
                detail: detail.to_owned(),
                presentation: match entity {
                    D3Entity::Matter(row) => row.presentation.clone(),
                    _ => None,
                },
            },
        )?,
    }
    cache(tx, host, "d3", &entity.key(), entity)
}

fn remove_entity(tx: &Transaction<'_>, host: &str, key: &str) -> Result<()> {
    if let Some(entity) = cached::<D3Entity>(tx, host, "d3", key)? {
        let (kind, id, _, _) = legacy_projection(&entity);
        if let D3Entity::Message(row) = entity {
            tx.execute(
                "DELETE FROM remote_messages WHERE host_id=?1 AND bot_id=?2 AND message_id=?3",
                params![host, row.message.bot_id, row.message.message_id],
            )?;
        } else {
            remove(tx, host, kind, id)?;
        }
        remove(tx, host, "d3", key)?;
    }
    Ok(())
}

fn project(tx: &Transaction<'_>, host: &str, event: &Event) -> Result<()> {
    match &event.change {
        ProjectionEvent::Message(value) => {
            if !valid_id(&value.bot_id) || !valid_id(&value.message_id) {
                return Err(Error::Invalid);
            }
            tx.execute(
                "INSERT INTO remote_messages VALUES (?1,?2,?3,?4,?5)
                 ON CONFLICT(host_id,bot_id,message_id) DO UPDATE SET body=excluded.body",
                params![
                    host,
                    value.bot_id,
                    value.message_id,
                    event.event_seq,
                    bounded(value)?
                ],
            )?;
            tx.execute(
                "DELETE FROM remote_messages WHERE host_id=?1 AND bot_id=?2 AND seq <
                   (SELECT seq FROM remote_messages WHERE host_id=?1 AND bot_id=?2
                    ORDER BY seq DESC LIMIT 1 OFFSET ?3)",
                params![host, value.bot_id, MAX_MESSAGES_PER_BOT - 1],
            )?;
        }
        ProjectionEvent::Upsert { kind, value } => cache(tx, host, kind.key(), &value.id, value)?,
        ProjectionEvent::Remove { kind, id } => remove(tx, host, kind.key(), id)?,
        ProjectionEvent::ApprovalOpened(ticket) => {
            if cached::<(String, ApprovalReceipt)>(
                tx,
                host,
                "resolved",
                &ticket.approval_ticket_id,
            )?
            .is_none()
            {
                cache(tx, host, "pending", &ticket.approval_ticket_id, ticket)?;
            }
        }
        ProjectionEvent::ApprovalResolved { ticket_id, receipt } => {
            archive_approval(tx, host, ticket_id, receipt)?
        }
        ProjectionEvent::Ledger(snapshot) => {
            sum_ledger(&snapshot.today)?;
            sum_ledger(&snapshot.trailing_30_days)?;
            cache(tx, host, "ledger", "current", snapshot)?;
        }
    }
    Ok(())
}

fn archive_approval(
    tx: &Transaction<'_>,
    host: &str,
    id: &str,
    receipt: &ApprovalReceipt,
) -> Result<()> {
    let facts = |receipt: &ApprovalReceipt| match receipt {
        ApprovalReceipt::Resolved {
            resolved_by,
            resolved_at_ms,
        }
        | ApprovalReceipt::AlreadyResolved {
            resolved_by,
            resolved_at_ms,
        } => (resolved_by.clone(), *resolved_at_ms),
    };
    if let Some((_, previous)) = cached::<(String, ApprovalReceipt)>(tx, host, "resolved", id)?
        && facts(receipt) != facts(&previous)
    {
        return Err(Error::Conflict);
    }
    cache(tx, host, "resolved", id, &(id, receipt))?;
    remove(tx, host, "pending", id)
}

fn bounded(value: &impl Serialize) -> Result<Vec<u8>> {
    let bytes = encode(value)?;
    if bytes.len() > MAX_PROJECTION_BYTES {
        return Err(Error::Invalid);
    }
    Ok(bytes)
}

fn cache(
    tx: &Transaction<'_>,
    host: &str,
    kind: &str,
    id: &str,
    value: &impl Serialize,
) -> Result<()> {
    let valid_key = if kind == "d3" {
        id.split('/').all(valid_id)
    } else {
        valid_id(id)
    };
    if !valid_id(host) || !valid_key {
        return Err(Error::Invalid);
    }
    tx.execute(
        "INSERT INTO remote_projections VALUES (?1,?2,?3,?4)
         ON CONFLICT(host_id,kind,id) DO UPDATE SET body=excluded.body",
        params![host, kind, id, bounded(value)?],
    )?;
    Ok(())
}

fn remove(tx: &Transaction<'_>, host: &str, kind: &str, id: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM remote_projections WHERE host_id=?1 AND kind=?2 AND id=?3",
        params![host, kind, id],
    )?;
    Ok(())
}

fn cached<T: serde::de::DeserializeOwned>(
    db: &Connection,
    host: &str,
    kind: &str,
    id: &str,
) -> Result<Option<T>> {
    let body = db
        .query_row(
            "SELECT body FROM remote_projections WHERE host_id=?1 AND kind=?2 AND id=?3",
            params![host, kind, id],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional()?;
    body.map(|body| decode(&body)).transpose()
}

fn projections<T: serde::de::DeserializeOwned>(
    db: &Connection,
    host: Option<&str>,
    kind: &str,
) -> Result<Vec<Hosted<T>>> {
    let mut stmt = db.prepare(
        "SELECT host_id,body FROM remote_projections WHERE (?1 IS NULL OR host_id=?1) AND kind=?2 ORDER BY host_id,id",
    )?;
    decode_hosted(stmt.query([host, Some(kind)])?)
}

fn hosted_rows<T: serde::de::DeserializeOwned>(
    db: &Connection,
    sql: &str,
    host: Option<&str>,
) -> Result<Vec<Hosted<T>>> {
    let mut stmt = db.prepare(sql)?;
    decode_hosted(stmt.query([host])?)
}

fn decode_hosted<T: serde::de::DeserializeOwned>(
    mut rows: rusqlite::Rows<'_>,
) -> Result<Vec<Hosted<T>>> {
    let mut values = Vec::new();
    while let Some(row) = rows.next()? {
        values.push(Hosted {
            host_id: row.get(0)?,
            value: decode(row.get_ref(1)?.as_blob().map_err(|_| Error::Invalid)?)?,
        });
    }
    Ok(values)
}

fn sync_hosts(db: &Connection, host: Option<&str>) -> Result<Vec<SyncCursor>> {
    let mut stmt = db.prepare(
        "SELECT host_id,last_seen_seq,last_synced_at_ms FROM remote_hosts WHERE (?1 IS NULL OR host_id=?1) ORDER BY host_id",
    )?;
    Ok(stmt
        .query_map([host], |row| {
            Ok(SyncCursor {
                host_id: row.get(0)?,
                last_seen_seq: row.get(1)?,
                last_synced_at_ms: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn mutation(db: &Connection, host: &str, id: Uuid) -> Result<Mutation> {
    let (target_id, input, state) = db
        .query_row(
            "SELECT target_id,input,state FROM remote_mutations WHERE host_id=?1 AND id=?2",
            params![host, id.to_string()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            },
        )
        .optional()?
        .ok_or(Error::Conflict)?;
    Ok(Mutation {
        client_mutation_id: id,
        target_id,
        input: decode(&input)?,
        state: decode(&state)?,
    })
}

fn outbox(db: &Connection, host: Option<&str>) -> Result<Vec<Hosted<Mutation>>> {
    let mut stmt = db.prepare(
        "SELECT host_id,id,target_id,input,state FROM remote_mutations WHERE (?1 IS NULL OR host_id=?1) ORDER BY rowid",
    )?;
    let mut rows = stmt.query([host])?;
    let mut values = Vec::new();
    while let Some(row) = rows.next()? {
        values.push(Hosted {
            host_id: row.get(0)?,
            value: Mutation {
                client_mutation_id: Uuid::parse_str(
                    row.get_ref(1)?.as_str().map_err(|_| Error::Invalid)?,
                )
                .map_err(|_| Error::Invalid)?,
                target_id: row.get(2)?,
                input: decode(row.get_ref(3)?.as_blob().map_err(|_| Error::Invalid)?)?,
                state: decode(row.get_ref(4)?.as_blob().map_err(|_| Error::Invalid)?)?,
            },
        });
    }
    Ok(values)
}

fn sum_ledger<'a>(rows: impl IntoIterator<Item = &'a LedgerEntry>) -> Result<Vec<LedgerEntry>> {
    let mut sums = BTreeMap::<(&str, bool), DecimalAmount>::new();
    for entry in rows {
        if !valid_currency(&entry.currency) {
            return Err(Error::Invalid);
        }
        let total = sums
            .entry((
                &entry.currency,
                entry.cost_basis == CostBasis::SubscriptionEquivalent,
            ))
            .or_default();
        *total = total.checked_add(entry.amount).ok_or(Error::Invalid)?;
    }
    Ok(sums
        .into_iter()
        .map(|((currency, reference), amount)| LedgerEntry {
            currency: currency.into(),
            cost_basis: if reference {
                CostBasis::SubscriptionEquivalent
            } else {
                CostBasis::ApiActual
            },
            amount,
        })
        .collect())
}
