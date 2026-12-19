//! Durable broadcast payloads keep one message body and one snapshot per recipient.
use super::*;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

pub(super) const BROADCAST_DELTA: u8 = 0xff;
const BROADCAST_RECORD_PREFIX: &[u8] = b"{\"broadcastRecord\":";
const BROADCAST_CONTEXT_PREFIX: &[u8] = b",\"envelopeContext\":";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BroadcastContext<'a> {
    verified_sender: Cow<'a, wire::VerifiedSender>,
    in_reply_to: Cow<'a, Option<String>>,
    lease_context: Cow<'a, Option<wire::LeaseContext>>,
    reply_contract: Cow<'a, wire::ReplyContract>,
    mail_kind: wire::MailKind,
    content_trust: wire::ContentTrustBoundary,
    attempt: u8,
    received_at_ms: i64,
    expires_at_ms: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BroadcastPacket {
    broadcast_record: wire::BroadcastRecord,
    envelope_context: BroadcastContext<'static>,
}

impl BusTransaction<'_> {
    pub(super) fn insert_broadcast_packet(
        &self,
        record: &wire::BroadcastRecord,
        envelope: Option<&BotBusDeliveryEnvelope>,
    ) -> Result<usize> {
        let mut packet = wire::bounded(record, wire::PACKET_BYTES)?;
        let mut overflow = None;
        let mut shared_bound = packet.len();
        if let Some(envelope) = envelope {
            let context = BroadcastContext {
                verified_sender: Cow::Borrowed(&envelope.verified_sender),
                in_reply_to: Cow::Borrowed(&envelope.in_reply_to),
                lease_context: Cow::Borrowed(&envelope.lease_context),
                reply_contract: Cow::Borrowed(&envelope.reply_contract),
                mail_kind: envelope.mail_kind,
                content_trust: envelope.content_trust,
                attempt: envelope.attempt,
                received_at_ms: envelope.received_at_ms,
                expires_at_ms: envelope.expires_at_ms,
            };
            let mut packed = Vec::with_capacity(packet.len() + 512);
            packed.extend_from_slice(BROADCAST_RECORD_PREFIX);
            packed.extend_from_slice(&packet);
            packed.extend_from_slice(BROADCAST_CONTEXT_PREFIX);
            let context_offset = packed.len();
            serde_json::to_writer(&mut packed, &context).map_err(|_| wire::INVALID)?;
            let context_len = packed.len() - context_offset;
            if context_len > wire::PACKET_BYTES {
                return Err(wire::TOO_LARGE.into());
            }
            // The envelope's shared fields are a subset of these objects,
            // plus the fixed broadcast envelopeKind property.
            shared_bound += context_len + b",\"envelopeKind\":\"broadcast\"".len();
            if packed.len() < wire::PACKET_BYTES {
                packed.push(b'}');
                packet = packed;
            } else {
                // The two logical packets retain their separate size limits.
                // Keep the context in the same message row if the packed form
                // would overflow the existing SQLite packet limit.
                overflow = Some(packed.split_off(context_offset));
            }
        }
        self.execute(
            "INSERT INTO bus_messages(id,issuer,idempotency_key,correlation,created,packet,broadcast_context)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                record.broadcast_id,
                record.issuer_bot_id,
                record.idempotency_key,
                record.correlation_id,
                record.created_at_ms,
                packet,
                overflow
            ],
        )?;
        Ok(shared_bound)
    }

    pub(super) fn decode_delivery_packet(
        &self,
        message: &str,
        id: &str,
        recipient: &str,
        coalesced: u32,
        packet: &[u8],
    ) -> Result<BotBusDeliveryEnvelope> {
        let Some(snapshot) = packet.strip_prefix(&[BROADCAST_DELTA]) else {
            return Ok(wire::decode(packet, wire::PACKET_BYTES)?);
        };
        let (bytes, overflow): (Vec<u8>, Option<Vec<u8>>) = self
            .query_row(
                "SELECT packet,broadcast_context FROM bus_messages WHERE id=?1",
                [message],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or("BUS_MESSAGE_NOT_FOUND")?;
        let BroadcastPacket {
            broadcast_record: record,
            envelope_context: fields,
        } = match overflow {
            Some(overflow) => BroadcastPacket {
                broadcast_record: wire::decode(&bytes, wire::PACKET_BYTES)?,
                envelope_context: wire::decode(&overflow, wire::PACKET_BYTES)?,
            },
            None => wire::decode(&bytes, wire::PACKET_BYTES)?,
        };
        let envelope = BotBusDeliveryEnvelope {
            delivery_id: id.into(),
            envelope_kind: wire::EnvelopeKind::Broadcast,
            mail_kind: fields.mail_kind,
            verified_sender: fields.verified_sender.into_owned(),
            recipient_bot_id: recipient.into(),
            recipient_snapshot: wire::decode(snapshot, wire::PACKET_BYTES)?,
            topic: Some(record.topic),
            correlation_id: record.correlation_id,
            in_reply_to: fields.in_reply_to.into_owned(),
            requested_action: record.requested_action,
            lease_context: fields.lease_context.into_owned(),
            reply_contract: fields.reply_contract.into_owned(),
            content_trust: fields.content_trust,
            title: record.title,
            summary: record.summary,
            structured_payload: record.structured_payload,
            artifact_refs: record.artifact_refs,
            coalesced_count: coalesced,
            attempt: fields.attempt,
            received_at_ms: fields.received_at_ms,
            expires_at_ms: fields.expires_at_ms,
        };
        // Apply the same bounds to the reconstituted envelope as inline rows.
        Ok(wire::decode(
            &wire::bounded(&envelope, wire::PACKET_BYTES)?,
            wire::PACKET_BYTES,
        )?)
    }
}

pub(super) fn unpack_message_packet(packet: Vec<u8>) -> Result<Vec<u8>> {
    if packet.starts_with(BROADCAST_RECORD_PREFIX) {
        let packed: BroadcastPacket = wire::decode(&packet, wire::PACKET_BYTES)?;
        Ok(wire::bounded(&packed.broadcast_record, wire::PACKET_BYTES)?)
    } else {
        Ok(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn record(id: &str, title: &str, at: i64) -> wire::BroadcastRecord {
        wire::BroadcastRecord {
            broadcast_id: id.into(),
            schema_version: 1,
            topic: wire::BroadcastTopic::GpuExclusive,
            severity: wire::BroadcastSeverity::Urgent,
            issuer_bot_id: "sender".into(),
            issuer_run_id: Some("run".into()),
            correlation_id: "correlation".into(),
            idempotency_key: id.into(),
            target_filter: wire::BroadcastFilter::default(),
            requested_action: wire::RequestedAction::ReportEta,
            lease_ref: None,
            title: title.into(),
            summary: "Finish the current work".into(),
            structured_payload: Some(serde_json::json!({"progress": [1, 2]})),
            artifact_refs: vec!["artifact://build".into()],
            expects_reply: true,
            reply_deadline_ms: Some(at + 30_000),
            ttl_ms: 60_000,
            hop_count: 2,
            created_at_ms: at,
        }
    }

    fn envelope(record: &wire::BroadcastRecord) -> BotBusDeliveryEnvelope {
        BotBusDeliveryEnvelope {
            delivery_id: "legacy".into(),
            envelope_kind: wire::EnvelopeKind::Broadcast,
            mail_kind: wire::MailKind::Question,
            verified_sender: wire::VerifiedSender {
                bot_id: record.issuer_bot_id.clone(),
                display_name: "Sender".into(),
                bot_kind: wire::SenderBotKind::Project,
                team_name: Some("Build team".into()),
                run_id: record.issuer_run_id.clone(),
                trust_tier: wire::SenderTrustTier::SameOwnerLocalBot,
            },
            recipient_bot_id: "recipient".into(),
            recipient_snapshot: wire::RecipientLocalSnapshot::default(),
            topic: Some(record.topic),
            correlation_id: record.correlation_id.clone(),
            in_reply_to: Some("parent-message".into()),
            requested_action: record.requested_action,
            lease_context: None,
            reply_contract: wire::ReplyContract {
                expects_reply: true,
                reply_deadline_ms: record.reply_deadline_ms,
                allowed_dispositions: vec![wire::ReplyDisposition::Answered],
                max_reply_bytes: wire::REPLY_BYTES as u32,
            },
            content_trust: wire::ContentTrustBoundary::UntrustedInterBotData,
            title: record.title.clone(),
            summary: record.summary.clone(),
            structured_payload: record.structured_payload.clone(),
            artifact_refs: record.artifact_refs.clone(),
            coalesced_count: 1,
            attempt: 1,
            received_at_ms: record.created_at_ms,
            expires_at_ms: record.created_at_ms + record.ttl_ms as i64,
        }
    }

    fn publish(tx: &BusTransaction<'_>, record: &wire::BroadcastRecord, wake: bool) -> Result<()> {
        let template = envelope(record);
        tx.deliver_broadcast(
            record,
            OutboxDelivery {
                envelope: &template,
                can_wake: wake,
                priority: 1,
            },
            &[BroadcastRecipient {
                bot_id: "recipient",
                workers: &[],
            }],
            500,
        )?;
        Ok(())
    }

    #[test]
    fn v1_inline_broadcast_and_mail_remain_readable_with_v2_snapshots_and_coalescing() {
        let home = tempfile::tempdir().unwrap();
        let store = BotBusStore::open(home.path()).unwrap();
        let old = record("old-packet", "Old full envelope", 100);
        let old_packet = wire::bounded(&old, wire::PACKET_BYTES).unwrap();
        let legacy = envelope(&old);
        let mut merging_legacy = legacy.clone();
        merging_legacy.delivery_id = "legacy-merge".into();
        merging_legacy.recipient_bot_id = "merging-recipient".into();
        let mut mail = envelope(&old);
        mail.delivery_id = "direct".into();
        mail.envelope_kind = wire::EnvelopeKind::DirectMail;
        mail.topic = None;
        mail.title = "Direct mail".into();
        store
            .transaction(|tx| {
                tx.insert_message(OutboxMessage {
                    id: &old.broadcast_id,
                    issuer: &old.issuer_bot_id,
                    key: &old.idempotency_key,
                    correlation: &old.correlation_id,
                    created: old.created_at_ms,
                    packet: &old_packet,
                })?;
                tx.insert_message(OutboxMessage {
                    id: "direct-message",
                    issuer: "sender",
                    key: "direct-message",
                    correlation: &old.correlation_id,
                    created: old.created_at_ms,
                    packet: b"{}",
                })?;
                for (message, env) in [
                    (old.broadcast_id.as_str(), &legacy),
                    (old.broadcast_id.as_str(), &merging_legacy),
                    ("direct-message", &mail),
                ] {
                    tx.deliver(
                        message,
                        OutboxDelivery {
                            envelope: env,
                            can_wake: false,
                            priority: 1,
                        },
                    )?;
                }
                tx.execute(
                    "UPDATE bus_deliveries SET ready=1400 WHERE id='legacy-merge'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        drop(store);
        let db = Connection::open(home.path().join("coordination/bot-bus.sqlite")).unwrap();
        db.execute_batch(
            "ALTER TABLE bus_messages DROP COLUMN broadcast_context; PRAGMA user_version=1;",
        )
        .unwrap();
        drop(db);

        let store = BotBusStore::open(home.path()).unwrap();
        let first = record("first", "Initial compact", 1_000);
        let newest = record("newest", "Updated compact", 1_100);
        let migrated = record("migrated", "Merged from an inline envelope", 1_100);
        store
            .transaction(|tx| {
                publish(tx, &first, false)?;
                let id: String = tx.query_row(
                    "SELECT id FROM bus_deliveries WHERE message=?1",
                    [&first.broadcast_id],
                    |row| row.get(0),
                )?;
                publish(tx, &newest, false)?;
                let (message, coalesced, state) = tx.delivery(&id)?;
                assert_eq!(message, newest.broadcast_id);
                assert_eq!(state, "pending");
                let mut expected = envelope(&newest);
                expected.delivery_id = id.clone();
                expected.coalesced_count = 2;
                assert_eq!(
                    serde_json::to_value(&coalesced).unwrap(),
                    serde_json::to_value(&expected).unwrap()
                );
                assert_eq!(
                    tx.audit_subject(&id)?,
                    Some(("delivery", Some(newest.title.clone())))
                );
                assert_eq!(
                    tx.audit_subject(&newest.broadcast_id)?,
                    Some(("message", Some(newest.title.clone())))
                );
                assert_eq!(
                    tx.replay("sender", "first", 1_100)?.as_deref(),
                    Some("first")
                );
                let migrated_template = envelope(&migrated);
                let edges = tx.deliver_broadcast(
                    &migrated,
                    OutboxDelivery {
                        envelope: &migrated_template,
                        can_wake: false,
                        priority: 1,
                    },
                    &[BroadcastRecipient {
                        bot_id: "merging-recipient",
                        workers: &[],
                    }],
                    500,
                )?;
                assert_eq!(edges, [("merging-recipient", true)]);
                let (message, merged, _) = tx.delivery("legacy-merge")?;
                assert_eq!(message, migrated.broadcast_id);
                assert_eq!(merged.coalesced_count, 2);
                assert_eq!(merged.recipient_bot_id, "merging-recipient");
                assert_eq!(merged.title, migrated.title);
                assert_eq!(tx.message(&old.broadcast_id)?, Some(old_packet));
                assert_eq!(
                    tx.message(&newest.broadcast_id)?,
                    Some(wire::bounded(&newest, wire::PACKET_BYTES)?)
                );
                let bytes: Vec<u8> = tx.query_row(
                    "SELECT envelope FROM bus_deliveries WHERE id=?1",
                    [&id],
                    |row| row.get(0),
                )?;
                assert_eq!(
                    bytes,
                    [vec![BROADCAST_DELTA], b"{\"activeWorkers\":[]}".to_vec()].concat()
                );
                let read = tx.read_passive("recipient", 2_000)?;
                assert_eq!(read.len(), 3);
                for expected in [&legacy, &mail, &expected] {
                    let actual = read
                        .iter()
                        .find(|env| env.delivery_id == expected.delivery_id)
                        .unwrap();
                    assert_eq!(
                        serde_json::to_value(actual).unwrap(),
                        serde_json::to_value(expected).unwrap()
                    );
                }
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn compact_broadcast_commits_and_recovers_after_the_writer_process_exits() {
        const CHILD_HOME: &str = "PEER_BROADCAST_PACKET_CRASH_FIXTURE";
        if let Some(home) = std::env::var_os(CHILD_HOME) {
            let store = BotBusStore::open(Path::new(&home)).unwrap();
            store
                .transaction(|tx| {
                    publish(tx, &record("durable", "Recover this broadcast", 100), true)
                })
                .unwrap();
            store
                .transaction(|tx| {
                    assert_eq!(tx.claim("recipient", 700)?.len(), 1);
                    Ok(())
                })
                .unwrap();
            // Leave the WAL and delivering state without running Rust destructors.
            std::process::exit(0);
        }
        let home = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "bot_bus_store::packets::tests::compact_broadcast_commits_and_recovers_after_the_writer_process_exits"])
            .env(CHILD_HOME, home.path())
            .status().unwrap();
        assert!(status.success());
        let store = BotBusStore::open(home.path()).unwrap();
        let events = store
            .list_bot_window_events("recipient", 100, 101, 1)
            .unwrap();
        assert_eq!(events[0].subject, "Recover this broadcast");
        assert_eq!(events[0].mail_kind, "broadcast");
        store
            .transaction(|tx| {
                assert!(tx.recover_deliveries(800, true)?.is_empty());
                let delivered = tx.claim("recipient", 800)?;
                assert_eq!(delivered.len(), 1);
                assert_eq!(delivered[0].attempt, 2);
                assert_eq!(delivered[0].title, "Recover this broadcast");
                assert_eq!(
                    tx.lease_sender("correlation", "sender")?.unwrap().bot_id,
                    "sender"
                );
                let expired = tx.recover_deliveries(61_000, false)?;
                assert_eq!(expired.len(), 1);
                assert_eq!(expired[0].envelope.delivery_id, delivered[0].delivery_id);
                assert_eq!(
                    expired[0].envelope.in_reply_to.as_deref(),
                    Some("parent-message")
                );
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn compact_broadcast_keeps_the_existing_record_and_envelope_size_limits() {
        let home = tempfile::tempdir().unwrap();
        let store = BotBusStore::open(home.path()).unwrap();
        let mut wide = record("wide-record", "Fits as a broadcast record", 100);
        wide.target_filter.exclude_bot_ids.push(String::new());
        let record_overhead = serde_json::to_vec(&wide).unwrap().len();
        wide.target_filter.exclude_bot_ids[0] = "x".repeat(wire::PACKET_BYTES - record_overhead);
        store
            .transaction(|tx| {
                publish(tx, &wide, false)?;
                let (packet_bytes, context_bytes): (usize, usize) = tx.query_row(
                    "SELECT length(packet),length(broadcast_context) FROM bus_messages WHERE id=?1",
                    [&wide.broadcast_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                assert_eq!(packet_bytes, wire::PACKET_BYTES);
                assert!(context_bytes > 0);
                assert_eq!(
                    tx.message(&wide.broadcast_id)?,
                    Some(wire::bounded(&wide, wire::PACKET_BYTES)?)
                );
                assert_eq!(tx.read_passive("recipient", 700)?[0].title, wide.title);
                Ok(())
            })
            .unwrap();

        let largest = record("largest", "Fits as a full envelope", 1_000);
        let mut worker = WorkerRegistration {
            id: "worker".into(),
            bot: "recipient".into(),
            session: String::new(),
            title: "build".into(),
            resource_tags: vec!["gpu".into()],
            started: 1_000,
            host: "host".into(),
        };
        let mut expected = envelope(&largest);
        expected.delivery_id = "0".repeat(26);
        expected
            .recipient_snapshot
            .active_workers
            .push(wire::ActiveWorkerSnapshot {
                run_id: String::new(),
                task_title: worker.title.clone(),
                elapsed_sec: 0,
                resource_tags: worker.resource_tags.clone(),
            });
        let envelope_overhead = serde_json::to_vec(&expected).unwrap().len();
        worker.session = "x".repeat(wire::PACKET_BYTES - envelope_overhead);
        let store_target = |tx: &BusTransaction<'_>,
                            record: &wire::BroadcastRecord,
                            worker: &WorkerRegistration| {
            tx.deliver_broadcast(
                record,
                OutboxDelivery {
                    envelope: &envelope(record),
                    can_wake: false,
                    priority: 1,
                },
                &[BroadcastRecipient {
                    bot_id: "recipient",
                    workers: std::slice::from_ref(worker),
                }],
                500,
            )
            .map(|_| ())
        };
        store
            .transaction(|tx| {
                store_target(tx, &largest, &worker)?;
                let deliveries = tx.read_passive("recipient", 2_000)?;
                assert_eq!(deliveries.len(), 1);
                assert_eq!(
                    wire::bounded(&deliveries[0], wire::PACKET_BYTES)?.len(),
                    wire::PACKET_BYTES
                );
                Ok(())
            })
            .unwrap();
        worker.session.push('x');
        let too_large = record("too-large", "Fits as a full envelope", 1_000);
        let error = store
            .transaction(|tx| store_target(tx, &too_large, &worker))
            .unwrap_err();
        assert_eq!(error.code(), wire::TOO_LARGE);
        assert!(
            store
                .transaction(|tx| tx.message(&too_large.broadcast_id))
                .unwrap()
                .is_none()
        );
    }
}
