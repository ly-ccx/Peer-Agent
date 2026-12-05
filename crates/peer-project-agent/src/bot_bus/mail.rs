use super::*;
use serde::{Deserialize, Serialize};
use store::{BroadcastRecipient, OutboxDelivery, OutboxMessage};
use wire::{
    BotBusDeliveryEnvelope as Envelope, EnvelopeKind, MailKind, ReplyDisposition, RequestedAction,
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MailRequest {
    pub recipient_bot_id: String,
    pub mail_kind: MailKind,
    pub title: String,
    pub summary: String,
    pub idempotency_key: String,
    pub correlation_id: Option<String>,
    pub reply_deadline_ms: Option<i64>,
    pub structured_payload: Option<Value>,
    #[serde(default)]
    pub artifact_refs: Vec<String>,
}
pub struct BotMailHub<'a>(pub &'a BotBus);
pub struct HostBroadcastBus<'a>(pub &'a BotBus);
pub(super) struct Body<'a> {
    pub title: &'a str,
    pub summary: &'a str,
    pub payload: Option<&'a Value>,
    pub refs: &'a [String],
}
pub(super) struct Delivery<'a> {
    pub kind: EnvelopeKind,
    pub mail: MailKind,
    pub topic: Option<wire::BroadcastTopic>,
    pub action: RequestedAction,
    pub correlation: &'a str,
    pub parent: Option<&'a str>,
    pub lease: Option<&'a StoredLease>,
    pub deadline: Option<i64>,
    pub at: i64,
    pub expires: i64,
}
impl Delivery<'_> {
    pub fn envelope(
        &self,
        sender: &wire::VerifiedSender,
        bot: &BotRuntime,
        workers: &[WorkerRegistration],
        body: &Body<'_>,
    ) -> store::Result<Envelope> {
        let mut envelope = self.envelope_template(sender, body);
        self.address(&mut envelope, bot, workers)?;
        Ok(envelope)
    }

    fn envelope_template(&self, sender: &wire::VerifiedSender, body: &Body<'_>) -> Envelope {
        let allowed = if self.deadline.is_some() {
            vec![
                ReplyDisposition::AcceptedImmediate,
                ReplyDisposition::YieldingWithEta,
                ReplyDisposition::BusyCannotYield,
                ReplyDisposition::Answered,
                ReplyDisposition::DeclinedPolicy,
            ]
        } else {
            Vec::new()
        };
        Envelope {
            delivery_id: String::new(),
            envelope_kind: self.kind,
            mail_kind: self.mail,
            verified_sender: sender.clone(),
            recipient_bot_id: String::new(),
            recipient_snapshot: wire::RecipientLocalSnapshot::default(),
            topic: self.topic,
            correlation_id: self.correlation.into(),
            in_reply_to: self.parent.map(Into::into),
            requested_action: self.action,
            lease_context: self.lease.map(|l| wire::LeaseContext {
                lease_id: l.id.clone(),
                resource_kind: l.resource,
                fencing_token: l.token,
                state: l.state,
                expires_at_ms: l.expires,
                scheduler_gate_active: matches!(
                    l.state,
                    wire::LeaseState::Active | wire::LeaseState::Draining
                ),
            }),
            reply_contract: wire::ReplyContract {
                expects_reply: self.deadline.is_some(),
                reply_deadline_ms: self.deadline,
                allowed_dispositions: allowed,
                max_reply_bytes: wire::REPLY_BYTES as u32,
            },
            content_trust: wire::ContentTrustBoundary::UntrustedInterBotData,
            title: body.title.into(),
            summary: body.summary.into(),
            structured_payload: body.payload.cloned(),
            artifact_refs: body.refs.to_vec(),
            coalesced_count: 1,
            attempt: 1,
            received_at_ms: self.at,
            expires_at_ms: self.expires,
        }
    }

    fn address(
        &self,
        envelope: &mut Envelope,
        bot: &BotRuntime,
        workers: &[WorkerRegistration],
    ) -> store::Result<()> {
        envelope.delivery_id = wire::new_id()?;
        envelope.recipient_bot_id.clone_from(&bot.sender.bot_id);
        envelope.recipient_snapshot = worker_snapshot(workers, self.at);
        Ok(())
    }
}
pub(super) fn signed(
    index: &ActiveRuntimeIndex,
    bot: &str,
    run: Option<&str>,
) -> store::Result<wire::VerifiedSender> {
    let mut sender = index
        .bots
        .get(bot)
        .ok_or("BUS_BOT_UNAVAILABLE")?
        .sender
        .clone();
    sender.run_id = run.map(Into::into);
    Ok(sender)
}
fn reply_preview(summary: &str) -> &str {
    let mut end = summary.len().min(2048);
    while !summary.is_char_boundary(end) {
        end -= 1;
    }
    &summary[..end]
}
fn chain(
    tx: &BusTransaction<'_>,
    bot: &str,
    parent: Option<&str>,
    requested: Option<&str>,
    max_hops: u8,
) -> store::Result<(String, u8, Option<String>)> {
    if let Some(id) = parent {
        let (message, env, _) = tx.delivery(id)?;
        if env.recipient_bot_id != bot || requested.is_some_and(|r| r != env.correlation_id) {
            return Err(wire::INVALID.into());
        }
        let bytes = tx.message(&message)?.ok_or("BUS_MESSAGE_NOT_FOUND")?;
        let packet: Value = wire::decode(&bytes, wire::PACKET_BYTES)?;
        let hop = packet["hopCount"].as_u64().unwrap_or(0).saturating_add(1);
        let hop = u8::try_from(hop).map_err(|_| wire::LOOP)?;
        wire::validate_hops(hop, max_hops)?;
        Ok((env.correlation_id, hop, Some(message)))
    } else {
        let correlation = match requested {
            Some(s) if wire::valid_id(s) => s.to_owned(),
            Some(_) => return Err(wire::INVALID.into()),
            None => wire::new_id()?,
        };
        Ok((correlation, 0, None))
    }
}
impl BotMailHub<'_> {
    pub fn send(
        &self,
        bot: &str,
        run: &str,
        parent: Option<&str>,
        r: MailRequest,
    ) -> Result<Value> {
        self.send_at(bot, run, parent, r, now())
    }
    pub(super) fn send_at(
        &self,
        bot: &str,
        run: &str,
        parent: Option<&str>,
        mut r: MailRequest,
        at: i64,
    ) -> Result<Value> {
        wire::bounded(&r, wire::PACKET_BYTES).map_err(reject)?;
        wire::clean_title(&mut r.title).map_err(reject)?;
        wire::validate_content(
            &r.summary,
            2048,
            r.structured_payload.as_ref(),
            &r.artifact_refs,
        )
        .map_err(reject)?;
        if !wire::valid_key(&r.idempotency_key)
            || !crate::is_uuid_v4(&r.recipient_bot_id)
            || bot == r.recipient_bot_id
            || r.mail_kind == MailKind::Reply
        {
            return Err(reject(wire::INVALID));
        }
        let expires = at + wire::DEFAULT_TTL_MS as i64;
        let deadline = if r.mail_kind == MailKind::Status {
            None
        } else {
            let wait = r.reply_deadline_ms.unwrap_or(90_000);
            if !(5000..=wire::DEFAULT_TTL_MS as i64).contains(&wait) {
                return Err(reject(wire::INVALID));
            }
            Some(at + wait)
        };
        let cat = self.0.index()?;
        let result = self
            .0
            .store
            .transaction(|tx| {
                if let Some(id) = tx.replay(bot, &r.idempotency_key, at)? {
                    return Ok(json!({"messageId":id,"replayed":true}));
                }
                let sender = signed(&cat.0, bot, Some(run))?;
                let recipient = cat
                    .0
                    .bots
                    .get(&r.recipient_bot_id)
                    .ok_or("BUS_BOT_UNAVAILABLE")?;
                let mutes = tx.mutes()?;
                if [bot, "*", &r.recipient_bot_id]
                    .iter()
                    .any(|b| mutes.contains(*b))
                {
                    return Err("BUS_MUTED".into());
                }
                let (corr, hops, previous) = chain(
                    tx,
                    bot,
                    parent,
                    r.correlation_id.as_deref(),
                    self.0.max_hops,
                )?;
                tx.check_route(bot, &r.recipient_bot_id, &corr, at)?;
                tx.rate(bot, false, at)?;
                let id = wire::new_id()?;
                let packet = wire::bounded(
                    &json!({
                        "messageId":id,"issuerBotId":bot,"issuerRunId":run,"request":r,
                        "correlationId":corr,"hopCount":hops,"createdAtMs":at
                    }),
                    wire::PACKET_BYTES,
                )?;
                tx.insert_message(OutboxMessage {
                    id: &id,
                    issuer: bot,
                    key: &r.idempotency_key,
                    correlation: &corr,
                    created: at,
                    packet: &packet,
                })?;
                let delivery = Delivery {
                    kind: EnvelopeKind::DirectMail,
                    mail: r.mail_kind,
                    topic: None,
                    action: RequestedAction::InformOnly,
                    correlation: &corr,
                    parent: previous.as_deref(),
                    lease: None,
                    deadline,
                    at,
                    expires,
                };
                let env = delivery.envelope(
                    &sender,
                    recipient,
                    &tx.workers_for(&recipient.sender.bot_id)?,
                    &Body {
                        title: &r.title,
                        summary: &r.summary,
                        payload: r.structured_payload.as_ref(),
                        refs: &r.artifact_refs,
                    },
                )?;
                tx.deliver(
                    &id,
                    OutboxDelivery {
                        envelope: &env,
                        can_wake: r.mail_kind != MailKind::Status,
                        priority: 1,
                    },
                )?;
                tx.audit(at, "mail_sent", &id, bot)?;
                Ok(json!({"messageId":id,"deliveryId":env.delivery_id,"correlationId":corr}))
            })
            .map_err(|e| self.0.audit_rejection(bot, e))?;
        Ok(result)
    }
    pub fn reply(&self, bot: &str, run: &str, ack: wire::BotBusAckAndReply) -> Result<Value> {
        ack.validate().map_err(reject)?;
        let cat = self.0.index()?;
        let at = now();
        let result = self
            .0
            .store
            .transaction(|tx| {
                if let Some(token) = ack.fencing_token_acked {
                    let (_, original, _) = tx.delivery(&ack.delivery_id)?;
                    if original.recipient_bot_id != bot {
                        return Err("BUS_NOT_RECIPIENT".into());
                    }
                    if let Some(ctx) = original.lease_context
                        && (token < ctx.fencing_token
                            || tx.lease(&ctx.lease_id)?.is_some_and(|l| {
                                !matches!(
                                    l.state,
                                    wire::LeaseState::Draining | wire::LeaseState::Active
                                )
                            }))
                    {
                        return Ok(json!({"ignored":true,"reason":"stale_fencing_token"}));
                    }
                }
                let Some(action) = tx.reply(bot, &ack, at)? else {
                    return Ok(json!({"replayed":true}));
                };
                let env = &action.envelope;
                if ack.local_resources_clear == Some(true)
                    && tx.workers()?.iter().any(|w| {
                        w.bot == bot && w.conflicts(wire::HostResourceKind::HeavyBuildSlots)
                    })
                {
                    return Err("LEASE_WORKERS_STILL_ACTIVE".into());
                }
                let mut grant = None;
                if let Some(ctx) = &env.lease_context {
                    if ack.fencing_token_acked != Some(ctx.fencing_token) {
                        return Err("LEASE_FENCE_MISMATCH".into());
                    }
                    if ack.local_resources_clear == Some(true)
                        && tx.acknowledge_clear(&ctx.lease_id, ctx.fencing_token, bot, at)?
                    {
                        grant = tx.lease(&ctx.lease_id)?;
                    }
                }
                let sender = signed(&cat.0, bot, Some(run))?;
                tx.check_route(bot, &env.verified_sender.bot_id, &env.correlation_id, at)?;
                tx.rate(bot, false, at)?;
                let parsed = serde_json::to_value(&ack).map_err(|_| wire::INVALID)?;
                let body = Body {
                    title: "Reply",
                    summary: reply_preview(&ack.summary),
                    payload: ack.structured_payload.as_ref(),
                    refs: &ack.artifact_refs,
                };
                publish_notice(
                    tx,
                    &cat.0,
                    Notice {
                        sender: &sender,
                        to: &env.verified_sender.bot_id,
                        correlation: &env.correlation_id,
                        parent: &action.message,
                        key: &ack.delivery_id,
                        body,
                        at,
                        lease: None,
                        topic: None,
                        reason: "reply",
                        packet: Some(&parsed),
                    },
                )?;
                if let Some(l) = grant {
                    super::resource::notify_granted(tx, &cat.0, &l, at)?;
                }
                Ok(json!({"deliveryId":ack.delivery_id,"accepted":true}))
            })
            .map_err(|e| self.0.audit_rejection(bot, e))?;
        Ok(result)
    }
}
pub(super) struct Notice<'a> {
    pub sender: &'a wire::VerifiedSender,
    pub to: &'a str,
    pub correlation: &'a str,
    pub parent: &'a str,
    pub key: &'a str,
    pub body: Body<'a>,
    pub at: i64,
    pub lease: Option<&'a StoredLease>,
    pub topic: Option<wire::BroadcastTopic>,
    pub reason: &'a str,
    pub packet: Option<&'a Value>,
}
pub(super) fn publish_notice(
    tx: &BusTransaction<'_>,
    cat: &ActiveRuntimeIndex,
    n: Notice<'_>,
) -> store::Result<()> {
    let Some(recipient) = cat.bots.get(n.to) else {
        tx.audit(n.at, "recipient_unavailable", n.parent, n.to)?;
        return Ok(());
    };
    let id = wire::new_id()?;
    let hops = if n.reason == "reply" {
        let source = tx.message(n.parent)?.ok_or("BUS_MESSAGE_NOT_FOUND")?;
        wire::decode::<Value>(&source, wire::PACKET_BYTES)?["hopCount"]
            .as_u64()
            .unwrap_or(0)
    } else {
        0
    };
    let packet = wire::bounded(
        &json!({"kind":n.reason,"inReplyTo":n.parent,"receipt":n.packet,"hopCount":hops}),
        wire::PACKET_BYTES,
    )?;
    tx.insert_message(OutboxMessage {
        id: &id,
        issuer: &n.sender.bot_id,
        key: n.key,
        correlation: n.correlation,
        created: n.at,
        packet: &packet,
    })?;
    let direct = n.reason == "reply";
    let env = Delivery {
        kind: if direct {
            EnvelopeKind::DirectMail
        } else {
            EnvelopeKind::LeaseSystemNotice
        },
        mail: MailKind::Reply,
        topic: n.topic,
        action: if n.topic == Some(wire::BroadcastTopic::LeaseReleased) {
            RequestedAction::ResumeQueued
        } else {
            RequestedAction::InformOnly
        },
        correlation: n.correlation,
        parent: Some(n.parent),
        lease: n.lease,
        deadline: None,
        at: n.at,
        expires: n.at + 600_000,
    }
    .envelope(n.sender, recipient, &tx.workers_for(n.to)?, &n.body)?;
    let m = tx.mutes()?;
    let wakes = !m.contains("*") && !m.contains(n.to) && !m.contains(&n.sender.bot_id);
    let delivery = tx.deliver(
        &id,
        OutboxDelivery {
            envelope: &env,
            can_wake: wakes,
            priority: 2,
        },
    );
    match delivery {
        Err(store::BusError::Rejected("BUS_INBOX_FULL")) if !direct => {
            tx.audit(n.at, "recipient_unavailable", &id, n.to)?;
        }
        other => {
            other?;
        }
    }
    tx.audit(n.at, n.reason, &id, n.to)?;
    Ok(())
}
impl HostBroadcastBus<'_> {
    pub fn publish(
        &self,
        bot: &str,
        run: &str,
        parent: Option<&str>,
        mut r: wire::BroadcastPublishRequest,
    ) -> Result<Value> {
        r.validate().map_err(reject)?;
        let cat = Arc::clone(&self.0.index()?.0);
        let result = self
            .0
            .store
            .transaction(|tx| {
                // Begin the coalescing window at writer admission, after a
                // cold catalog load or a wait for another SQLite writer.
                let at = now();
                if let Some(id) = tx.replay(bot, &r.idempotency_key, at)? {
                    return Ok(json!({"broadcastId":id,"replayed":true}));
                }
                let routing = self.0.routing(tx)?;
                let workers = &routing.workers;
                let sender = signed(&cat, bot, Some(run))?;
                let issuer = cat.bots.get(bot).ok_or("BUS_BOT_UNAVAILABLE")?;
                let lease = r
                    .lease_ref
                    .as_ref()
                    .map(|id| {
                        tx.lease(id)?
                            .filter(|l| {
                                l.holder == bot
                                    && matches!(
                                        l.state,
                                        wire::LeaseState::Active | wire::LeaseState::Draining
                                    )
                            })
                            .ok_or(store::BusError::Rejected("LEASE_NOT_OWNED"))
                    })
                    .transpose()?;
                let (corr, hops, previous) = chain(
                    tx,
                    bot,
                    parent,
                    r.correlation_id.as_deref(),
                    self.0.max_hops,
                )?;
                let id = wire::new_id()?;
                let deadline = r.reply_deadline_ms.map(|d| at + d);
                // These topics require an active worker regardless of the
                // target filter. Start from the transaction's worker index.
                let requires_worker = matches!(
                    r.topic,
                    wire::BroadcastTopic::GpuExclusive
                        | wire::BroadcastTopic::HeavyBuild
                        | wire::BroadcastTopic::AudioExclusive
                        | wire::BroadcastTopic::PortConflict
                );
                let active = requires_worker
                    .then(|| workers.active())
                    .into_iter()
                    .flatten()
                    .filter_map(|(id, registrations)| Some((cat.bots.get(id)?, registrations)));
                let all = (!requires_worker)
                    .then(|| cat.bots.values())
                    .into_iter()
                    .flatten()
                    .map(|recipient| (recipient, workers.get(&recipient.sender.bot_id)));
                let mut targets = Vec::new();
                for (recipient, registrations) in active.chain(all) {
                    if recipient.matches(registrations, issuer, &r, &routing.mutes, lease.as_ref())
                    {
                        targets.push(BroadcastRecipient {
                            bot_id: &recipient.sender.bot_id,
                            snapshot: worker_snapshot(registrations, at),
                        });
                    }
                }
                let record = wire::BroadcastRecord {
                    broadcast_id: id.clone(),
                    schema_version: 1,
                    topic: r.topic,
                    severity: r.severity,
                    issuer_bot_id: bot.into(),
                    issuer_run_id: Some(run.into()),
                    correlation_id: corr.clone(),
                    idempotency_key: r.idempotency_key,
                    target_filter: r.target_filter,
                    requested_action: r.requested_action,
                    lease_ref: lease.as_ref().map(|l| wire::LeaseRef {
                        lease_id: l.id.clone(),
                        resource_kind: l.resource,
                        fencing_token: l.token,
                        window_start_ms: l.created,
                        expires_at_ms: l.expires,
                    }),
                    title: r.title,
                    summary: r.summary,
                    structured_payload: r.structured_payload,
                    artifact_refs: r.artifact_refs,
                    expects_reply: r.expects_reply,
                    reply_deadline_ms: deadline,
                    ttl_ms: r.ttl_ms,
                    hop_count: hops,
                    created_at_ms: at,
                };
                tx.insert_message(OutboxMessage {
                    id: &id,
                    issuer: bot,
                    key: &record.idempotency_key,
                    correlation: &corr,
                    created: at,
                    packet: &wire::bounded(&record, wire::PACKET_BYTES)?,
                })?;
                let wake = r.expects_reply
                    && r.severity != wire::BroadcastSeverity::Advisory
                    && r.topic != wire::BroadcastTopic::EnvChanged;
                let priority = if r.severity == wire::BroadcastSeverity::Urgent {
                    3
                } else {
                    1
                };
                let delivery = Delivery {
                    kind: EnvelopeKind::Broadcast,
                    mail: if wake {
                        MailKind::Question
                    } else {
                        MailKind::Status
                    },
                    topic: Some(r.topic),
                    action: r.requested_action,
                    correlation: &corr,
                    parent: previous.as_deref(),
                    lease: lease.as_ref(),
                    deadline: deadline.filter(|_| wake),
                    at,
                    expires: at + r.ttl_ms as i64,
                };
                let env = delivery.envelope_template(
                    &sender,
                    &Body {
                        title: &record.title,
                        summary: &record.summary,
                        payload: record.structured_payload.as_ref(),
                        refs: &record.artifact_refs,
                    },
                );
                let edges = tx.deliver_broadcast(
                    &id,
                    OutboxDelivery {
                        envelope: &env,
                        can_wake: wake,
                        priority,
                    },
                    &targets,
                    self.0.window_ms,
                )?;
                tx.broadcast_routes(bot, &corr, at, &edges)?;
                if wake && edges.iter().any(|(_, merged)| !merged) {
                    tx.rate(bot, true, at)?;
                }
                tx.audit(at, "broadcast_published", &id, bot)?;
                Ok(json!({"broadcastId":id,"correlationId":corr,"recipients":edges.len()}))
            })
            .map_err(|e| self.0.audit_rejection(bot, e))?;
        Ok(result)
    }
}
