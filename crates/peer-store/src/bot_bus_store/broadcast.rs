//! Broadcast fan-out shares one SQLite writer and one serialized envelope body.
use super::*;
use rusqlite::{
    ToSql, params_from_iter,
    types::{ToSqlOutput, ValueRef},
};
use std::{fmt::Write, ops::Range};

// Bound both SQLite parameter count and packet memory when a topic reaches
// more than the usual small set of recipients.
const FANOUT_CHUNK_SIZE: usize = 16;
static FANOUT_INSERTS: LazyLock<[String; FANOUT_CHUNK_SIZE]> = LazyLock::new(|| {
    std::array::from_fn(|slot| {
        let mut placeholders = String::new();
        for row in 0..=slot {
            let first = 12 + row * 3;
            write!(placeholders, ",(?{first},?{},?{})", first + 1, first + 2)
                .expect("formatting a String cannot fail");
        }
        format!(
            "WITH fanout(id,recipient,envelope) AS (VALUES {})
             INSERT INTO bus_deliveries(id,message,recipient,topic,correlation,state,can_wake,priority,ready,expires,deadline,attempt,coalesced,envelope)
             SELECT id,?1,recipient,?2,?3,'pending',?4,?5,?6,?7,?8,?9,?10,envelope
             FROM fanout
             WHERE NOT EXISTS (
                 SELECT 1 FROM fanout target WHERE EXISTS (
                     SELECT 1 FROM bus_deliveries INDEXED BY delivery_inbox
                     WHERE recipient=target.recipient AND expires>?11
                       AND state IN ('pending','delivering','awaiting_async_reply') LIMIT 1 OFFSET 63))",
            &placeholders[1..],
        )
    })
});

pub struct BroadcastRecipient<'a> {
    pub bot_id: &'a str,
    pub snapshot: wire::RecipientLocalSnapshot,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct EnvelopeTarget<'a> {
    delivery_id: &'a str,
    recipient_bot_id: &'a str,
    recipient_snapshot: &'a wire::RecipientLocalSnapshot,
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
        message: &str,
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
            return Ok(Vec::new());
        }
        let mut prior = self.broadcast_merge_candidates(targets, &delivery, topic)?;
        let now = envelope.received_at_ms;
        let ready = now.saturating_add(i64::from(window_ms));
        let body = shared_envelope_json(envelope)?;
        let mut bytes = self.delivery_bytes.borrow_mut();
        let chunk_capacity = FANOUT_CHUNK_SIZE.min(targets.len());
        bytes.reserve(body.len() * chunk_capacity);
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
                let position = append_envelope(
                    &body,
                    &EnvelopeTarget {
                        delivery_id: &id,
                        recipient_bot_id: target.bot_id,
                        recipient_snapshot: &target.snapshot,
                        coalesced_count: count,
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

    /// Find the earliest still-coalescible envelope per target under the
    /// same IMMEDIATE transaction that writes the fan-out.
    fn broadcast_merge_candidates(
        &self,
        targets: &[BroadcastRecipient<'_>],
        delivery: &OutboxDelivery<'_>,
        topic: &str,
    ) -> Result<HashMap<String, (String, u32)>> {
        let env = delivery.envelope;
        let ids: Vec<_> = targets.iter().map(|t| t.bot_id).collect();
        let targets = serde_json::to_string(&ids).map_err(|_| wire::INVALID)?;
        let mut query = self.sql.prepare_cached(
            "SELECT d.recipient,d.id,d.coalesced
             FROM json_each(?1) AS target CROSS JOIN bus_deliveries d INDEXED BY delivery_merge
             JOIN bus_messages m ON m.id=d.message
             WHERE d.recipient=target.value AND d.topic=?2 AND d.correlation=?3
               AND d.state='pending' AND d.ready>?4 AND d.can_wake=?5 AND d.expires>?4
               AND m.issuer=?6 ORDER BY d.ready,d.id",
        )?;
        let mut rows = query.query(params![
            targets,
            topic,
            env.correlation_id,
            env.received_at_ms,
            delivery.can_wake,
            env.verified_sender.bot_id
        ])?;
        let mut pending = HashMap::new();
        while let Some(row) = rows.next()? {
            pending
                .entry(row.get(0)?)
                .or_insert((row.get(1)?, row.get(2)?));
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
        let mut values = Vec::with_capacity(11 + rows.len() * 3);
        values.extend([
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
            ValueRef::Integer(env.received_at_ms),
        ]);
        for row in rows {
            values.extend([
                ValueRef::Text(row.id.as_bytes()),
                ValueRef::Text(row.recipient.as_bytes()),
                ValueRef::Blob(&bytes[row.bytes.clone()]),
            ]);
        }
        let sql = &FANOUT_INSERTS[rows.len() - 1];
        if self.execute(sql, params_from_iter(values.into_iter().map(BorrowedValue)))? != rows.len()
        {
            return Err("BUS_INBOX_FULL".into());
        }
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
    // Derive common fields from the canonical wire type so new shared fields
    // are serialized automatically. The target struct supplies these four keys.
    let mut value = serde_json::to_value(envelope).map_err(|_| wire::INVALID)?;
    let object = value.as_object_mut().ok_or(wire::INVALID)?;
    for key in [
        "deliveryId",
        "recipientBotId",
        "recipientSnapshot",
        "coalescedCount",
    ] {
        object.shift_remove(key);
    }
    serde_json::to_vec(&value).map_err(|_| wire::INVALID.into())
}

fn append_envelope(
    body: &[u8],
    target: &EnvelopeTarget<'_>,
    bytes: &mut Vec<u8>,
) -> Result<Range<usize>> {
    let start = bytes.len();
    serde_json::to_writer(&mut *bytes, target).map_err(|_| wire::INVALID)?;
    // Both sides are serde-encoded JSON objects. Join the properties without
    // escaping the shared strings again for every recipient.
    let _ = bytes.pop();
    bytes.push(b',');
    bytes.extend_from_slice(&body[1..]);
    let end = bytes.len();
    if end - start > wire::PACKET_BYTES {
        return Err(wire::TOO_LARGE.into());
    }
    Ok(start..end)
}
