use super::mail::{Body, Delivery, Notice, publish_notice, signed};
use super::*;
use store::{LeaseChange, LeaseRequest, OutboxDelivery, OutboxMessage};
use wire::{HostResourceKind as Resource, LeaseState};

pub struct HostResourceLease<'a>(pub &'a BotBus);
fn topic(kind: Resource) -> Option<wire::BroadcastTopic> {
    Some(match kind {
        Resource::GpuExclusive => wire::BroadcastTopic::GpuExclusive,
        Resource::HeavyBuildSlots => wire::BroadcastTopic::HeavyBuild,
        Resource::AudioRealtime => wire::BroadcastTopic::AudioExclusive,
        Resource::LocalPort(_) => wire::BroadcastTopic::PortConflict,
        Resource::DesktopForeground => return None,
    })
}
pub(super) fn notify_granted(
    tx: &BusTransaction<'_>,
    index: &ActiveRuntimeIndex,
    l: &StoredLease,
    at: i64,
) -> store::Result<()> {
    notify_change(
        tx,
        index,
        &LeaseChange {
            lease: l.clone(),
            affected: vec![l.holder.clone()],
        },
        at,
    )
}
fn notify_change(
    tx: &BusTransaction<'_>,
    index: &ActiveRuntimeIndex,
    change: &LeaseChange,
    at: i64,
) -> store::Result<()> {
    let l = &change.lease;
    let sender = match index.bots.get(&l.holder) {
        Some(holder) => holder.sender.clone(),
        None => match tx.lease_sender(&l.id, &l.holder)? {
            Some(saved) => saved,
            None => return Ok(()),
        },
    };
    let released = !matches!(l.state, LeaseState::Active | LeaseState::Draining);
    let reason = match l.state {
        LeaseState::Active => "lease_granted",
        LeaseState::Draining => "lease_draining",
        LeaseState::DrainTimedOut => "drain_timed_out",
        _ => "host.lease.released",
    };
    let mut recipients = change.affected.clone();
    if l.state == LeaseState::DrainTimedOut && !recipients.contains(&l.holder) {
        recipients.push(l.holder.clone());
    }
    for bot in recipients {
        let id = wire::new_id()?;
        let sender = &sender;
        let body = Body {
            title: reason,
            summary: if released {
                "The managed resource reservation ended. Recheck current admission before resuming."
            } else {
                "Core verified the managed resource lease state."
            },
            payload: None,
            refs: &[],
        };
        if l.state != LeaseState::Draining {
            publish_notice(
                tx,
                index,
                Notice {
                    sender,
                    to: &bot,
                    correlation: &l.id,
                    parent: &l.id,
                    key: &id,
                    body,
                    at,
                    lease: Some(l),
                    topic: released.then_some(wire::BroadcastTopic::LeaseReleased),
                    reason,
                    packet: None,
                },
            )?;
        } else if let Some(recipient) = index.bots.get(&bot) {
            let muted = tx.mutes()?;
            if muted.contains("*") || muted.contains(&bot) || muted.contains(&l.holder) {
                continue;
            }
            let env = Delivery {
                kind: wire::EnvelopeKind::Broadcast,
                mail: wire::MailKind::Question,
                topic: topic(l.resource),
                action: wire::RequestedAction::DrainAndAck,
                correlation: &l.id,
                parent: Some(&l.id),
                lease: Some(l),
                deadline: Some(l.drain_until.min(l.expires)),
                at,
                expires: l.drain_until.min(l.expires),
            }
            .envelope(sender, recipient, &tx.workers_for(&bot)?, &body)?;
            tx.insert_message(OutboxMessage {
                id: &id,
                issuer: &l.holder,
                key: &id,
                correlation: &l.id,
                created: at,
                packet: &wire::bounded(&json!({"leaseId":l.id,"hopCount":0}), wire::PACKET_BYTES)?,
            })?;
            tx.deliver(
                &id,
                OutboxDelivery {
                    envelope: &env,
                    can_wake: true,
                    priority: 3,
                },
            )?;
        }
    }
    Ok(())
}
impl HostResourceLease<'_> {
    pub fn request(
        &self,
        holder: &str,
        run: &str,
        resource: Resource,
        ttl: u64,
        wait: bool,
    ) -> Result<Value> {
        self.reserve(holder, run, resource, ttl, wait, false)
    }

    pub(super) fn reserve(
        &self,
        holder: &str,
        run: &str,
        resource: Resource,
        ttl: u64,
        wait: bool,
        approved: bool,
    ) -> Result<Value> {
        let cat = self.0.index()?;
        let at = now();
        let (receipt, leases) = self.0.store.transaction(|tx| {
            signed(&cat.0, holder, Some(run))?;
            self.0.remove_dead_workers(tx)?;
            for change in tx.reclaim(at, |l| self.0.dead_instance(&l.host))? {
                notify_change(tx, &cat.0, &change, at)?;
            }
            let change = tx.request_lease(&LeaseRequest {
                holder,
                run,
                resource,
                now: at,
                ttl_ms: ttl,
                approved,
                host: self.0.instance_id(),
                wait,
            })?;
            let result = if let Some(mut change) = change {
                if change.lease.state == LeaseState::Active {
                    change.affected.push(holder.into());
                }
                notify_change(tx, &cat.0, &change, at)?;
                json!({"ok":true,"lease":change.lease,"managedResourcesOnly":true})
            } else {
                json!({"ok":false,"code":"LEASE_CONTENTION","queued":wait})
            };
            Ok((result, tx.coordination_leases()?))
        })?;
        self.0.leases.replace(&leases);
        self.0.committed();
        Ok(receipt)
    }
    pub fn release(&self, holder: Option<&str>, id: &str, token: u64) -> Result<Value> {
        let cat = self.0.index()?;
        let at = now();
        let (changed, leases) = self.0.store.transaction(|tx| {
            let change = tx.release(id, token, holder, at)?;
            if let Some(c) = &change {
                notify_change(tx, &cat.0, c, at)?;
                self.0.promote_waiters(tx, &cat.0, at)?;
            }
            Ok((change.is_some(), tx.coordination_leases()?))
        })?;
        self.0.leases.replace(&leases);
        self.0.committed();
        Ok(json!({"released":changed}))
    }
}
pub struct WorkerPermit {
    bus: Arc<BotBus>,
    id: String,
}
impl Drop for WorkerPermit {
    fn drop(&mut self) {
        if let Err(e) = self.bus.store.transaction(|tx| tx.finish_worker(&self.id)) {
            peer_runtime::diagnostics::stderr_line(format_args!("bus worker settlement: {e}"));
        }
        self.bus.committed();
    }
}
pub(crate) fn validate_tags(tags: &[String]) -> Result<&[String]> {
    if tags.len() > 16
        || tags.iter().any(|tag| {
            !matches!(
                tag.as_str(),
                "cargo" | "electron" | "gpu" | "godot" | "audio" | "heavy"
            ) && !tag
                .strip_prefix("port:")
                .and_then(|p| p.parse::<u16>().ok())
                .is_some_and(|p| p > 0 && tag == &format!("port:{p}"))
        })
    {
        return Err(reject("BUS_INVALID_RESOURCE_TAG"));
    }
    Ok(tags)
}
pub(crate) fn declared_tags(value: Option<&Value>) -> Result<Vec<String>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let tags: Vec<String> =
        serde_json::from_value(value.clone()).map_err(|_| reject("BUS_INVALID_RESOURCE_TAG"))?;
    validate_tags(&tags)?;
    Ok(tags)
}
pub fn worker(plan: &Value, bot: &str, session: &str) -> WorkerRegistration {
    let can_build = crate::resolve_work_session_profile(plan, "worker")
        .is_some_and(|p| p.allowlist.iter().any(|c| c == "local.shell.exec"))
        || plan["delegationOrigin"]["coordinationBinding"].is_object();
    let title = plan["title"].as_str().unwrap_or("Worker");
    let mut tags = Vec::new();
    if can_build {
        tags.push("heavy".into());
    }
    if let Ok(declared) = declared_tags(plan["delegationOrigin"].get("resourceTags")) {
        tags.extend(declared);
    }
    WorkerRegistration {
        id: String::new(),
        bot: bot.to_owned(),
        session: session.to_owned(),
        title: title.chars().take(120).collect(),
        resource_tags: tags,
        started: now(),
        host: String::new(),
    }
}
impl BotBus {
    pub(super) fn settle_action(
        &self,
        tx: &BusTransaction<'_>,
        cat: &ActiveRuntimeIndex,
        action: &store::DeliveryAction,
        at: i64,
    ) -> store::Result<()> {
        let env = &action.envelope;
        let sender = cat
            .bots
            .get(&env.recipient_bot_id)
            .map(|b| &b.sender)
            .unwrap_or(&env.verified_sender);
        publish_notice(
            tx,
            cat,
            Notice {
                sender,
                to: &env.verified_sender.bot_id,
                correlation: &env.correlation_id,
                parent: &action.message,
                key: &env.delivery_id,
                body: Body {
                    title: action.reason,
                    summary: action.reason,
                    payload: None,
                    refs: &[],
                },
                at,
                lease: None,
                topic: None,
                reason: action.reason,
                packet: None,
            },
        )
    }
    fn promote_waiters(
        &self,
        tx: &BusTransaction<'_>,
        cat: &ActiveRuntimeIndex,
        at: i64,
    ) -> store::Result<()> {
        let epochs = peer_store::HostLeaseStore::new(&self.home);
        for c in tx.promote_waiters(at, |bot, run, host| {
            if self.dead_instance(host) {
                return false;
            }
            epochs.inspect(bot).ok().flatten().is_some_and(|r| {
                format!("{}:{}:{}", r.host_id, r.pid, r.acquired_at) == run
                    && crate::parse_iso_ms(&r.heartbeat_at)
                        .is_some_and(|last| at - last < peer_store::HOST_LEASE_STALE_MS)
            })
        })? {
            notify_change(tx, cat, &c, at)?;
        }
        Ok(())
    }
    pub fn bus_recover(
        &self,
        startup: bool,
        mut orphan: impl FnMut(&StoredLease) -> bool,
    ) -> Result<()> {
        if !startup && !self.store.transaction(|tx| tx.maintenance_due(now()))? {
            self.leases.replace(&[]);
            return Ok(());
        }
        let cat = self.index()?;
        let at = now();
        let active = self.store.transaction(|tx| {
            self.remove_dead_workers(tx)?;
            for a in tx.recover_deliveries(at, startup)? {
                self.settle_action(tx, &cat.0, &a, at)?;
            }
            for c in tx.reclaim(at, |l| self.dead_instance(&l.host) || orphan(l))? {
                notify_change(tx, &cat.0, &c, at)?;
            }
            self.promote_waiters(tx, &cat.0, at)?;
            tx.coordination_leases()
        })?;
        self.leases.replace(&active);
        Ok(())
    }
    pub fn finish_deliveries(
        &self,
        items: &[wire::BotBusDeliveryEnvelope],
        busy: bool,
        error: Option<&str>,
    ) -> Result<()> {
        let cat = self.index()?;
        let at = now();
        self.store.transaction(|tx| {
            for e in items {
                if let Some(a) = tx.finish(&e.delivery_id, at, busy, error)? {
                    self.settle_action(tx, &cat.0, &a, at)?;
                }
            }
            Ok(())
        })?;
        self.committed();
        Ok(())
    }
    pub fn register(self: &Arc<Self>, mut w: WorkerRegistration) -> Result<Option<WorkerPermit>> {
        self.refresh_leases()?;
        w.host = self.instance_id().into();
        w.id = wire::new_id().map_err(reject)?;
        let (ok, leases) = self
            .store
            .transaction(|tx| Ok((tx.register_worker(&w)?, tx.coordination_leases()?)))?;
        self.leases.replace(&leases);
        Ok(ok.then(|| WorkerPermit {
            bus: self.clone(),
            id: w.id,
        }))
    }
    pub(crate) fn heartbeat_holder(&self, holder: &str, run: &str) -> Result<()> {
        Ok(self
            .store
            .transaction(|tx| tx.heartbeat_holder(holder, run, self.instance_id(), now()))?)
    }
    pub fn refresh_leases(&self) -> Result<()> {
        let at = now();
        let data_version = self.store.data_version()?;
        let mut cache = self
            .lease_version
            .lock()
            .map_err(|_| reject("BUS_INDEX_UNAVAILABLE"))?;
        if cache.is_some_and(|(v, due)| v == data_version && at < due) {
            return Ok(());
        }
        let leases = self.store.transaction(|tx| tx.coordination_leases())?;
        if leases.iter().any(|l| {
            self.dead_instance(&l.host)
                || l.expires <= now()
                || l.heartbeat <= now() - 60_000
                || (l.state == LeaseState::Draining && l.drain_until <= now())
        }) {
            self.bus_recover(false, |_| false)?;
        } else {
            self.leases.replace(&leases);
        }
        let due = leases.iter().fold(at + 1000, |next, l| {
            next.min(l.expires)
                .min(l.heartbeat + 60_000)
                .min(if l.state == LeaseState::Draining {
                    l.drain_until
                } else {
                    i64::MAX
                })
        });
        *cache = Some((data_version, due));
        Ok(())
    }
    pub fn gate(&self, w: &WorkerRegistration) -> bool {
        [
            Resource::GpuExclusive,
            Resource::HeavyBuildSlots,
            Resource::AudioRealtime,
        ]
        .iter()
        .any(|kind| w.conflicts(*kind) && self.leases.conflicts(&w.bot, *kind))
            || w.resource_tags
                .iter()
                .filter_map(|s| s.strip_prefix("port:")?.parse::<u16>().ok())
                .any(|p| self.leases.conflicts(&w.bot, Resource::LocalPort(p)))
    }
}
