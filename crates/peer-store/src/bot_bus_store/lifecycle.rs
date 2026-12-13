use super::*;
use serde::Serialize;
use wire::{BotBusAckAndReply, BotBusDeliveryEnvelope};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEvent {
    pub seq: u64,
    pub at: i64,
    pub kind: String,
    pub subject: String,
    pub bot: String,
}
pub struct DeliveryAction {
    pub envelope: BotBusDeliveryEnvelope,
    pub message: String,
    pub reason: &'static str,
}

impl BusTransaction<'_> {
    pub fn cursor(&self) -> Result<u64> {
        Ok(
            self.query_row("SELECT COALESCE(max(seq),0) FROM bus_audit_log", [], |r| {
                r.get(0)
            })?,
        )
    }

    pub fn bind_turn(&self, batch: &[BotBusDeliveryEnvelope], conversation: &str) -> Result<()> {
        for item in batch {
            if self.execute(
                "UPDATE bus_deliveries SET conversation=?2 WHERE id=?1 AND state='delivering'",
                params![item.delivery_id, conversation],
            )? != 1
            {
                return Err("BUS_DELIVERY_CHANGED".into());
            }
        }
        Ok(())
    }

    pub fn delivery_detail(&self, id: &str) -> Result<serde_json::Value> {
        let (message, env, state) = self.delivery(id)?;
        let (conversation, receipt, attempt): (Option<String>, Option<Vec<u8>>, u8) = self
            .query_row(
                "SELECT conversation,receipt,attempt FROM bus_deliveries WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
        let receipt = receipt
            .map(|bytes| wire::decode::<BotBusAckAndReply>(&bytes, wire::REPLY_BYTES))
            .transpose()?;
        Ok(
            serde_json::json!({"messageId":message,"envelope":env,"state":state,"attempt":attempt,"conversationId":conversation,"receipt":receipt}),
        )
    }

    pub fn awaiting_replies(&self, bot: &str, at: i64) -> Result<Vec<serde_json::Value>> {
        let mut stmt=self.sql.prepare_cached("SELECT id,correlation,deadline FROM bus_deliveries INDEXED BY delivery_inbox
            WHERE recipient=?1 AND state='awaiting_async_reply' AND expires>?2 AND deadline>?2
            AND state IN ('pending','delivering','awaiting_async_reply') ORDER BY deadline,id LIMIT 64")?;
        Ok(stmt
            .query_map(params![bot, at], |r| {
                Ok(serde_json::json!({"deliveryId":r.get::<_,String>(0)?,
            "correlationId":r.get::<_,String>(1)?,"replyDeadlineMs":r.get::<_,i64>(2)?}))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// Non-consuming, recipient-bound view. Never expose packets or internal worker snapshots.
    pub fn control_inbox(
        &self,
        bot: &str,
        at: i64,
        offset: u64,
        limit: u64,
    ) -> Result<Vec<serde_json::Value>> {
        let mut stmt=self.sql.prepare_cached("SELECT d.id,d.state FROM bus_deliveries d JOIN bus_messages m ON d.message=m.id WHERE d.recipient=?1 AND d.ready<=?2 AND d.expires>?2 AND (d.deadline IS NULL OR d.deadline>?2)
        AND d.state IN ('pending','delivering','awaiting_async_reply')
        AND NOT EXISTS(SELECT 1 FROM bus_mutes WHERE bot IN ('*',d.recipient,m.issuer))
        ORDER BY d.ready,d.id LIMIT ?3 OFFSET ?4")?;
        let rows = stmt.query_map(params![bot, at, limit.min(101), offset], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut items = vec![];
        for row in rows {
            let (id, state) = row?;
            let (_, env, _) = self.delivery(&id)?;
            if env.recipient_bot_id != bot {
                return Err("BUS_NOT_RECIPIENT".into());
            }
            use peer_protocol::memory::MemorySourceOrigin;
            let origin = match env.envelope_kind {
                wire::EnvelopeKind::DirectMail => MemorySourceOrigin::InterBotMail,
                _ => MemorySourceOrigin::HostBroadcast,
            };
            items.push(serde_json::json!({
                "deliveryId":id, "state":state, "kind":env.mail_kind, "sourceOrigin":origin,
                "contentTrust":env.content_trust,"inReplyTo":env.in_reply_to,
                "matterId":env.structured_payload.as_ref().and_then(|v|v.get("matterId").and_then(|v|v.as_str())),
                "sender":env.verified_sender,"correlationId":env.correlation_id,
                "title":env.title,"summary":env.summary,"replyContract":env.reply_contract
            }));
        }
        Ok(items)
    }
    pub fn read_passive(&self, bot: &str, at: i64) -> Result<Vec<BotBusDeliveryEnvelope>> {
        let mut stmt = self.sql.prepare_cached("SELECT d.id,d.envelope,d.message,d.coalesced FROM bus_deliveries d INDEXED BY delivery_inbox JOIN bus_messages m ON d.message=m.id
            WHERE d.recipient=?1 AND d.state='pending' AND d.can_wake=0 AND d.expires>?2 AND d.ready<=?2
            AND d.state IN ('pending','delivering','awaiting_async_reply')
            AND NOT EXISTS(SELECT 1 FROM bus_mutes WHERE bot IN ('*',d.recipient,m.issuer)) ORDER BY d.priority DESC,d.ready,d.id LIMIT 4")?;
        let rows = stmt
            .query_map(params![bot, at], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u32>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut passive = Vec::with_capacity(rows.len());
        for (id, bytes, message, coalesced) in rows {
            passive.push(self.decode_delivery_packet(&message, &id, bot, coalesced, &bytes)?);
            self.execute(
                "UPDATE bus_deliveries SET state='completed' WHERE id=?1",
                [&id],
            )?;
            self.audit(at, "passive_read", &id, bot)?;
        }
        Ok(passive)
    }

    pub fn trace(&self, after: u64, limit: u16) -> Result<Vec<AuditEvent>> {
        let mut q = self.sql.prepare_cached(
            "SELECT seq,at,kind,subject,bot FROM bus_audit_log WHERE seq>?1 ORDER BY seq LIMIT ?2",
        )?;
        Ok(q.query_map(params![after, limit.clamp(1, 256)], |r| {
            Ok(AuditEvent {
                seq: r.get(0)?,
                at: r.get(1)?,
                kind: r.get(2)?,
                subject: r.get(3)?,
                bot: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
    // Timeline rows carry a small text preview. Full packets and approval joins
    // remain behind the explicit message and delivery lookups.
    pub fn audit_subject(&self, id: &str) -> Result<Option<(&'static str, Option<String>)>> {
        let title: Option<Option<String>> = self
            .query_row(
                "SELECT substr(CASE WHEN substr(d.envelope,1,1)=X'FF' THEN COALESCE(
                    json_extract(CAST(m.packet AS TEXT), '$.broadcastRecord.title'),
                    json_extract(CAST(m.packet AS TEXT), '$.title'))
                  ELSE json_extract(CAST(d.envelope AS TEXT), '$.title') END, 1, 120)
                 FROM bus_deliveries d JOIN bus_messages m ON m.id=d.message WHERE d.id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(title) = title {
            return Ok(Some(("delivery", title)));
        }
        let title: Option<Option<String>> = self
            .query_row(
                "SELECT substr(COALESCE(
                json_extract(CAST(packet AS TEXT), '$.broadcastRecord.title'),
                json_extract(CAST(packet AS TEXT), '$.title'),
                json_extract(CAST(packet AS TEXT), '$.request.title')
             ), 1, 120) FROM bus_messages WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(title.map(|title| ("message", title)))
    }

    pub fn mute(&self, scope: &str, enabled: bool, now: i64) -> Result<()> {
        let changed = if enabled {
            self.execute("INSERT OR IGNORE INTO bus_mutes VALUES(?1)", [scope])?
        } else {
            self.execute("DELETE FROM bus_mutes WHERE bot=?1", [scope])?
        };
        if changed != 0 {
            self.routing_changed.set(true);
        }
        self.audit(now, "mute_changed", scope, scope)?;
        Ok(())
    }
    pub fn mutes(&self) -> Result<std::collections::HashSet<String>> {
        let mut stmt = self.sql.prepare_cached("SELECT bot FROM bus_mutes")?;
        Ok(stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn rate(&self, bot: &str, wake_broadcast: bool, now: i64) -> Result<()> {
        let (bucket, capacity, period) = if wake_broadcast {
            ("broadcast", 2.0, 600_000.0)
        } else {
            ("mail", 10.0, 3_000.0)
        };
        let current: Option<(f64, i64)> = self
            .query_row(
                "SELECT tokens,at FROM bus_rates WHERE bot=?1 AND bucket=?2",
                params![bot, bucket],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let tokens = if let Some((tokens, at)) = current {
            let elapsed = now.saturating_sub(at).max(0);
            if wake_broadcast && elapsed < 15_000 {
                return Err("BUS_RATE_LIMITED".into());
            }
            (tokens + elapsed as f64 / period).min(capacity)
        } else {
            capacity
        };
        if tokens < 1.0 {
            return Err("BUS_RATE_LIMITED".into());
        }
        self.execute("INSERT INTO bus_rates VALUES(?1,?2,?3,?4) ON CONFLICT(bot,bucket) DO UPDATE SET tokens=excluded.tokens,at=excluded.at",params![bot,bucket,tokens-1.0,now])?;
        Ok(())
    }
    pub fn check_route(&self, sender: &str, to: &str, correlation: &str, now: i64) -> Result<()> {
        let cutoff = now.saturating_sub(60_000);
        self.execute("DELETE FROM bus_routes WHERE at<=?1", [cutoff])?;
        let rounds:u32=self.query_row("SELECT min((SELECT count(*) FROM bus_routes WHERE issuer=?1 AND recipient=?2 AND correlation=?3),(SELECT count(*) FROM bus_routes WHERE issuer=?2 AND recipient=?1 AND correlation=?3))",params![sender,to,correlation],|r|r.get(0))?;
        if rounds >= 6 {
            return Err(wire::LOOP.into());
        }
        self.execute(
            "INSERT INTO bus_routes VALUES(?1,?2,?3,?4)",
            params![sender, to, correlation, now],
        )?;
        Ok(())
    }
    /// Check and record every edge of a broadcast under the same writer lock.
    /// Reverse edges alone can close a loop, so a new correlation needs no
    /// per-recipient history queries.
    pub fn broadcast_routes(
        &self,
        sender: &str,
        correlation: &str,
        now: i64,
        edges: &[(&str, bool)],
    ) -> Result<()> {
        if edges.is_empty() {
            return Ok(());
        }
        self.execute(
            "DELETE FROM bus_routes WHERE at<=?1",
            [now.saturating_sub(60_000)],
        )?;
        let edges = serde_json::to_string(edges).map_err(|_| wire::INVALID)?;
        let bindings = params![sender, correlation, edges];
        let looped: bool = self.query_row(
            "SELECT CASE WHEN EXISTS(SELECT 1 FROM bus_routes WHERE correlation=?2) THEN EXISTS(
                SELECT 1 FROM json_each(?3) AS edge
                WHERE EXISTS (SELECT 1 FROM bus_routes
                    WHERE correlation=?2 AND issuer=edge.value ->> 0 AND recipient=?1
                    LIMIT 1 OFFSET 5)
                AND EXISTS (SELECT 1 FROM bus_routes
                    WHERE correlation=?2 AND issuer=?1 AND recipient=edge.value ->> 0
                    LIMIT 1 OFFSET 5)) ELSE 0 END",
            bindings,
            |row| row.get(0),
        )?;
        if looped {
            return Err(wire::LOOP.into());
        }
        self.execute(
            "INSERT INTO bus_routes(issuer,recipient,correlation,at)
             SELECT ?1, value ->> 0, ?2, ?4 FROM json_each(?3) WHERE (value ->> 1)=0",
            params![sender, correlation, edges, now],
        )?;
        Ok(())
    }
    pub fn message(&self, id: &str) -> Result<Option<Vec<u8>>> {
        self.query_row("SELECT packet FROM bus_messages WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()?
        .map(super::packets::unpack_message_packet)
        .transpose()
    }
    pub fn delivery(&self, id: &str) -> Result<(String, BotBusDeliveryEnvelope, String)> {
        let (message, packet, state, recipient, coalesced): (String, Vec<u8>, String, String, u32) =
            self.query_row(
                "SELECT message,envelope,state,recipient,coalesced FROM bus_deliveries WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?
            .ok_or("BUS_DELIVERY_NOT_FOUND")?;
        let envelope = self.decode_delivery_packet(&message, id, &recipient, coalesced, &packet)?;
        Ok((message, envelope, state))
    }
    pub fn reply(
        &self,
        bot: &str,
        ack: &BotBusAckAndReply,
        now: i64,
    ) -> Result<Option<DeliveryAction>> {
        let (message, env, state) = self.delivery(&ack.delivery_id)?;
        if env.recipient_bot_id != bot {
            return Err("BUS_NOT_RECIPIENT".into());
        }
        if matches!(state.as_str(), "completed" | "awaiting_async_reply") {
            let prior: Option<Vec<u8>> = self.query_row(
                "SELECT receipt FROM bus_deliveries WHERE id=?1",
                [&ack.delivery_id],
                |r| r.get(0),
            )?;
            if prior.as_deref() == Some(wire::bounded(ack, wire::REPLY_BYTES)?.as_slice()) {
                return Ok(None);
            }
        }
        if !matches!(state.as_str(), "delivering" | "awaiting_async_reply")
            || env.expires_at_ms <= now
            || !env.reply_contract.expects_reply
            || env
                .reply_contract
                .reply_deadline_ms
                .is_none_or(|d| d <= now)
            || !env
                .reply_contract
                .allowed_dispositions
                .contains(&ack.disposition)
        {
            return Err("BUS_REPLY_CLOSED".into());
        }
        let next = if ack.disposition == wire::ReplyDisposition::YieldingWithEta
            && ack.local_resources_clear != Some(true)
        {
            "awaiting_async_reply"
        } else {
            "completed"
        };
        self.execute(
            "UPDATE bus_deliveries SET state=?3,receipt=?2 WHERE id=?1",
            params![
                ack.delivery_id,
                wire::bounded(ack, wire::REPLY_BYTES)?,
                next
            ],
        )?;
        self.audit(now, "replied", &ack.delivery_id, bot)?;
        Ok(Some(DeliveryAction {
            message,
            envelope: env,
            reason: "reply",
        }))
    }
    pub fn finish(
        &self,
        id: &str,
        now: i64,
        busy: bool,
        error: Option<&str>,
    ) -> Result<Option<DeliveryAction>> {
        let (message, env, state) = self.delivery(id)?;
        if state != "delivering" {
            return Ok(None);
        }
        let attempt: u8 = self.query_row(
            "SELECT attempt FROM bus_deliveries WHERE id=?1",
            [id],
            |r| r.get(0),
        )?;
        let (next, delay, inc, kind) = match error {
            _ if busy => ("pending", 250, 0, "recipient_busy"),
            Some(
                "quota"
                | "authentication"
                | "model_auth_rejected"
                | "model_quota_exhausted"
                | "insufficient_quota"
                | "gemini_spend_or_quota_exhausted",
            ) => ("dead_letter", 0, 0, "recipient_unavailable"),
            Some(
                "model_timeout"
                | "MODEL_TIMEOUT"
                | "model_transport_failed"
                | "model_stream_interrupted",
            ) if attempt >= 2 => ("dead_letter", 0, 0, "recipient_unavailable"),
            Some(_) if attempt >= 3 => ("dead_letter", 0, 0, "recipient_unavailable"),
            Some(_) => ("pending", 500, 1, "delivery_retry"),
            None if env.reply_contract.expects_reply => {
                ("awaiting_async_reply", 0, 0, "turn_completed_without_reply")
            }
            None => ("completed", 0, 0, "delivered"),
        };
        self.execute(
            "UPDATE bus_deliveries SET state=?2,ready=?3,attempt=attempt+?4 WHERE id=?1",
            params![id, next, now.saturating_add(delay), inc],
        )?;
        if let Some(code) = error
            .filter(|s| s.len() <= 96 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        {
            self.audit(now, code, id, &env.recipient_bot_id)?;
        }
        self.audit(now, kind, id, &env.recipient_bot_id)?;
        Ok(
            (next == "dead_letter" && env.envelope_kind != wire::EnvelopeKind::LeaseSystemNotice)
                .then_some(DeliveryAction {
                    message,
                    envelope: env,
                    reason: kind,
                }),
        )
    }
    pub fn recover_deliveries(&self, now: i64, startup: bool) -> Result<Vec<DeliveryAction>> {
        let mut stmt=self.sql.prepare_cached("SELECT id,message,envelope,deadline,recipient,coalesced FROM bus_deliveries WHERE state IN ('pending','delivering','awaiting_async_reply') AND (expires<=?1 OR deadline<=?1 OR (?2 AND state='delivering' AND attempt>=3))")?;
        let mut actions = Vec::new();
        let rows = stmt
            .query_map(params![now, startup], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, u32>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, message, bytes, deadline, recipient, coalesced) in rows {
            let env = self.decode_delivery_packet(&message, &id, &recipient, coalesced, &bytes)?;
            let expired = env.expires_at_ms <= now || deadline.is_some_and(|d| d <= now);
            let reason = if expired {
                "reply_timeout"
            } else {
                "recipient_unavailable"
            };
            self.execute(
                "UPDATE bus_deliveries SET state=?2 WHERE id=?1",
                params![id, if expired { "expired" } else { "dead_letter" }],
            )?;
            self.audit(
                now,
                if expired { "expired" } else { reason },
                &id,
                &env.recipient_bot_id,
            )?;
            if env.reply_contract.expects_reply {
                actions.push(DeliveryAction {
                    message,
                    envelope: env,
                    reason,
                });
            }
        }
        if startup {
            self.execute("UPDATE bus_deliveries SET state='pending',attempt=attempt+1 WHERE state='delivering'",[])?;
        }
        Ok(actions)
    }
    pub fn ready(&self, now: i64) -> Result<Vec<String>> {
        let mut stmt=self.sql.prepare_cached("SELECT DISTINCT recipient FROM bus_deliveries d JOIN bus_messages m ON m.id=d.message WHERE state='pending' AND can_wake=1 AND ready<=?1 AND expires>?1 AND (deadline IS NULL OR deadline>?1) AND NOT EXISTS(SELECT 1 FROM bus_mutes WHERE bot IN ('*',d.recipient,m.issuer))")?;
        Ok(stmt
            .query_map([now], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn maintenance_due(&self, now: i64) -> Result<bool> {
        Ok(self.query_row("SELECT EXISTS(SELECT 1 FROM bus_deliveries WHERE state IN ('pending','delivering','awaiting_async_reply') AND (expires<=?1 OR deadline<=?1))
          OR EXISTS(SELECT 1 FROM host_leases WHERE state IN ('draining','active'))
          OR EXISTS(SELECT 1 FROM worker_registrations) OR EXISTS(SELECT 1 FROM lease_waiters)",[now],|r|r.get(0))?)
    }
    pub fn lease_sender(&self, id: &str, holder: &str) -> Result<Option<wire::VerifiedSender>> {
        let delivery = self.query_row("SELECT d.id,d.message,d.recipient,d.coalesced,d.envelope FROM bus_deliveries d JOIN bus_messages m ON m.id=d.message WHERE d.correlation=?1 AND m.issuer=?2 ORDER BY m.created LIMIT 1",params![id,holder],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,u32>(3)?,r.get::<_,Vec<u8>>(4)?))).optional()?;
        Ok(delivery
            .map(|(id, message, recipient, coalesced, packet)| {
                self.decode_delivery_packet(&message, &id, &recipient, coalesced, &packet)
            })
            .transpose()?
            .map(|e| e.verified_sender))
    }
    pub fn next_due(&self, now: i64) -> Result<Option<i64>> {
        Ok(self.query_row("SELECT min(due) FROM (SELECT min(ready) AS due FROM bus_deliveries WHERE state='pending' AND can_wake=1 AND ready>?1 UNION ALL SELECT min(deadline) FROM bus_deliveries WHERE state IN ('pending','delivering','awaiting_async_reply') UNION ALL SELECT min(expires) FROM bus_deliveries WHERE state IN ('pending','delivering','awaiting_async_reply') UNION ALL SELECT min(min(expires,heartbeat+60000,CASE WHEN state='draining' THEN drain_until ELSE expires END)) FROM host_leases WHERE state IN ('active','draining'))",[now],|r|r.get(0))?)
    }
}
