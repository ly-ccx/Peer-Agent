//! Broadcast fan-out shares one SQLite writer and one serialized envelope body.
use super::packets::BROADCAST_DELTA;
use super::*;
use rusqlite::{
    ToSql, params_from_iter,
    types::{ToSqlOutput, ValueRef},
};
use serde::{Serialize, Serializer};
use std::{fmt::Write, ops::Range};

// Bound both SQLite parameter count and packet memory when a topic reaches
// more than the usual small set of recipients.
const FANOUT_CHUNK_SIZE: usize = 16;
static FANOUT_INSERTS: LazyLock<[String; FANOUT_CHUNK_SIZE]> = LazyLock::new(|| {
    std::array::from_fn(|slot| {
        let mut sql = String::from(
            "INSERT INTO bus_deliveries(id,message,recipient,topic,correlation,state,can_wake,priority,ready,expires,deadline,attempt,coalesced,envelope) VALUES ",
        );
        for row in 0..=slot {
            if row > 0 {
                sql.push(',');
            }
            let first = 11 + row * 3;
            write!(
                sql,
                "(?{first},?1,?{},?2,?3,'pending',?4,?5,?6,?7,?8,?9,?10,?{})",
                first + 1,
                first + 2
            )
            .expect("formatting a String cannot fail");
        }
        sql
    })
});

pub struct BroadcastRecipient<'a> {
    pub bot_id: &'a str,
    pub workers: &'a [WorkerRegistration],
}

struct WorkerSnapshots<'a> {
    workers: &'a [WorkerRegistration],
    now: i64,
}

impl Serialize for WorkerSnapshots<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_seq(self.workers.iter().map(|worker| worker.snapshot(self.now)))
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct EnvelopeAddress<'a> {
    delivery_id: &'a str,
    recipient_bot_id: &'a str,
    coalesced_count: u32,
}

struct PendingInsert<'a> {
    id: String,
    recipient: &'a str,
    bytes: Range<usize>,
}

struct BorrowedValue<'a>(ValueRef<'a>);

impl ToSql for BorrowedValue<'_> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::Borrowed(self.0))
    }
}

impl BusTransaction<'_> {
    pub fn deliver_broadcast<'a>(
        &self,
        record: &wire::BroadcastRecord,
        delivery: OutboxDelivery<'_>,
        targets: &[BroadcastRecipient<'a>],
        window_ms: u16,
    ) -> Result<Vec<(&'a str, bool)>> {
        let envelope = delivery.envelope;
        let topic = envelope.topic.ok_or(wire::INVALID)?.as_str();
        if !(250..=1000).contains(&window_ms) {
            return Err(wire::INVALID.into());
        }
        if targets.is_empty() {
            self.insert_broadcast_packet(record, None)?;
            return Ok(Vec::new());
        }
        let message = &record.broadcast_id;
        let shared_bound = self.insert_broadcast_packet(record, Some(envelope))?;
        let mut prior = self.admit_broadcast_targets(targets, &delivery, topic)?;
        let now = envelope.received_at_ms;
        let ready = now.saturating_add(i64::from(window_ms));
        let mut exact_shared_len = None;
        let mut bytes = self.delivery_bytes.borrow_mut();
        let chunk_capacity = FANOUT_CHUNK_SIZE.min(targets.len());
        let mut edges = Vec::with_capacity(targets.len());
        let mut pending = Vec::with_capacity(chunk_capacity);
        for chunk in targets.chunks(FANOUT_CHUNK_SIZE) {
            bytes.clear();
            for target in chunk {
                let existing = prior.remove(target.bot_id);
                let merged = existing.is_some();
                let (id, count) = match existing {
                    Some((id, count)) => (id, count.checked_add(1).ok_or("BUS_COALESCE_OVERFLOW")?),
                    None => (wire::new_id()?, envelope.coalesced_count),
                };
                let position = append_snapshot(
                    envelope,
                    shared_bound,
                    &mut exact_shared_len,
                    &EnvelopeAddress {
                        delivery_id: &id,
                        recipient_bot_id: target.bot_id,
                        coalesced_count: count,
                    },
                    WorkerSnapshots {
                        workers: target.workers,
                        now,
                    },
                    &mut bytes,
                )?;
                if merged {
                    self.execute(
                        "UPDATE bus_deliveries SET message=?2,envelope=?3,coalesced=?4,expires=?5,deadline=?6,priority=max(priority,?7) WHERE id=?1",
                        params![id, message, &bytes[position.clone()], count, envelope.expires_at_ms, envelope.reply_contract.reply_deadline_ms, delivery.priority],
                    )?;
                    bytes.truncate(position.start);
                } else {
                    pending.push(PendingInsert {
                        id,
                        recipient: target.bot_id,
                        bytes: position,
                    });
                }
                edges.push((target.bot_id, merged));
            }
            if !pending.is_empty() {
                self.insert_broadcast_batch(message, &delivery, topic, ready, &pending, &bytes)?;
                pending.clear();
            }
        }
        Ok(edges)
    }

    /// Resolve coalescing and inbox capacity together before binding any
    /// envelope bytes. A merge uses its existing slot even in a full inbox.
    fn admit_broadcast_targets(
        &self,
        targets: &[BroadcastRecipient<'_>],
        delivery: &OutboxDelivery<'_>,
        topic: &str,
    ) -> Result<HashMap<String, (String, u32)>> {
        let env = delivery.envelope;
        let mut ids = Vec::new();
        serde_json::Serializer::new(&mut ids)
            .collect_seq(targets.iter().map(|target| target.bot_id))
            .map_err(|_| wire::INVALID)?;
        let ids = std::str::from_utf8(&ids).map_err(|_| wire::INVALID)?;
        let mut query = self.sql.prepare_cached(
            "WITH admission AS NOT MATERIALIZED (
                SELECT target.value AS recipient, existing.id, existing.coalesced,
                    existing.id IS NULL AND EXISTS (
                        SELECT 1 FROM bus_deliveries INDEXED BY delivery_inbox
                        WHERE recipient=target.value AND expires>?4
                          AND state IN ('pending','delivering','awaiting_async_reply')
                        LIMIT 1 OFFSET 63) AS full
                FROM json_each(?1) AS target
                LEFT JOIN bus_deliveries existing ON existing.id=CASE WHEN EXISTS (
                    SELECT 1 FROM bus_deliveries INDEXED BY delivery_merge
                    WHERE topic=?2 AND correlation=?3 AND state='pending') THEN (
                    SELECT d.id FROM bus_deliveries d INDEXED BY delivery_merge
                    JOIN bus_messages m ON m.id=d.message
                    WHERE d.recipient=target.value AND d.topic=?2 AND d.correlation=?3
                      AND d.state='pending' AND d.ready>?4 AND d.can_wake=?5 AND d.expires>?4
                      AND m.issuer=?6 ORDER BY d.ready,d.id LIMIT 1) END
             )
             SELECT recipient,id,coalesced,full FROM admission WHERE id IS NOT NULL OR full",
        )?;
        let mut rows = query.query(params![
            ids,
            topic,
            env.correlation_id,
            env.received_at_ms,
            delivery.can_wake,
            env.verified_sender.bot_id
        ])?;
        let mut pending = HashMap::new();
        while let Some(row) = rows.next()? {
            if row.get(3)? {
                return Err("BUS_INBOX_FULL".into());
            }
            if let Some(id) = row.get(1)? {
                pending.insert(row.get(0)?, (id, row.get(2)?));
            }
        }
        Ok(pending)
    }

    fn insert_broadcast_batch(
        &self,
        message: &str,
        delivery: &OutboxDelivery<'_>,
        topic: &str,
        ready: i64,
        rows: &[PendingInsert<'_>],
        bytes: &[u8],
    ) -> Result<()> {
        let env = delivery.envelope;
        let common = [
            ValueRef::Text(message.as_bytes()),
            ValueRef::Text(topic.as_bytes()),
            ValueRef::Text(env.correlation_id.as_bytes()),
            ValueRef::Integer(i64::from(delivery.can_wake)),
            ValueRef::Integer(i64::from(delivery.priority)),
            ValueRef::Integer(ready),
            ValueRef::Integer(env.expires_at_ms),
            env.reply_contract
                .reply_deadline_ms
                .map_or(ValueRef::Null, ValueRef::Integer),
            ValueRef::Integer(i64::from(env.attempt)),
            ValueRef::Integer(i64::from(env.coalesced_count)),
        ];
        let targets = rows.iter().flat_map(|row| {
            [
                ValueRef::Text(row.id.as_bytes()),
                ValueRef::Text(row.recipient.as_bytes()),
                ValueRef::Blob(&bytes[row.bytes.clone()]),
            ]
        });
        let sql = &FANOUT_INSERTS[rows.len() - 1];
        self.execute(
            sql,
            params_from_iter(common.into_iter().chain(targets).map(BorrowedValue)),
        )?;
        if delivery.can_wake {
            self.changes
                .borrow_mut()
                .wakes
                .extend(rows.iter().map(|row| (row.recipient.into(), ready)));
        }
        Ok(())
    }
}

fn shared_envelope_json(envelope: &BotBusDeliveryEnvelope) -> Result<Vec<u8>> {
    // An exhaustive pattern makes additions to the canonical envelope an
    // explicit choice between shared fields and EnvelopeTarget.
    macro_rules! encode_shared_fields {
        ($($field:ident: $kind:ty),+ $(,)?) => {{
            #[derive(serde::Serialize)]
            #[serde(rename_all = "camelCase")]
            struct SharedEnvelope<'a> {
                $($field: &'a $kind),+
            }
            let BotBusDeliveryEnvelope {
                delivery_id: _,
                recipient_bot_id: _,
                recipient_snapshot: _,
                coalesced_count: _,
                $($field),+
            } = envelope;
            serde_json::to_vec(&SharedEnvelope { $($field),+ }).map_err(|_| wire::INVALID.into())
        }};
    }
    encode_shared_fields!(
        envelope_kind: wire::EnvelopeKind,
        mail_kind: wire::MailKind,
        verified_sender: wire::VerifiedSender,
        topic: Option<wire::BroadcastTopic>,
        correlation_id: String,
        in_reply_to: Option<String>,
        requested_action: wire::RequestedAction,
        lease_context: Option<wire::LeaseContext>,
        reply_contract: wire::ReplyContract,
        content_trust: wire::ContentTrustBoundary,
        title: String,
        summary: String,
        structured_payload: Option<serde_json::Value>,
        artifact_refs: Vec<String>,
        attempt: u8,
        received_at_ms: i64,
        expires_at_ms: i64,
    )
}

fn append_snapshot(
    envelope: &BotBusDeliveryEnvelope,
    shared_bound: usize,
    exact_shared_len: &mut Option<usize>,
    address: &EnvelopeAddress<'_>,
    active_workers: WorkerSnapshots<'_>,
    bytes: &mut Vec<u8>,
) -> Result<Range<usize>> {
    let start = bytes.len();
    bytes.push(BROADCAST_DELTA);
    serde_json::to_writer(
        &mut *bytes,
        &wire::RecipientLocalSnapshot { active_workers },
    )
    .map_err(|_| wire::INVALID)?;
    let end = bytes.len();
    let snapshot_len = end - start - 1;
    // Merging the two JSON objects removes one brace and adds the snapshot
    // property. Each byte in an address may require six bytes when escaped.
    let snapshot_overhead = snapshot_len + b",\"recipientSnapshot\":".len() - 1;
    let address_bound = 128 + 6 * (address.delivery_id.len() + address.recipient_bot_id.len());
    if shared_bound + snapshot_overhead + address_bound > wire::PACKET_BYTES {
        let shared_len = match exact_shared_len {
            Some(len) => *len,
            None => {
                let len = shared_envelope_json(envelope)?.len();
                *exact_shared_len = Some(len);
                len
            }
        };
        let address_len = serde_json::to_vec(address)
            .map_err(|_| wire::INVALID)?
            .len();
        if shared_len + snapshot_overhead + address_len > wire::PACKET_BYTES {
            return Err(wire::TOO_LARGE.into());
        }
    }
    Ok(start..end)
}
