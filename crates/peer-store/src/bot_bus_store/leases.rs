use super::*;
use peer_protocol::bot_bus::{HostResourceKind, LeaseState};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredLease {
    pub id: String,
    pub resource: HostResourceKind,
    pub holder: String,
    pub run: String,
    pub token: u64,
    pub state: LeaseState,
    pub created: i64,
    pub drain_until: i64,
    pub expires: i64,
    pub heartbeat: i64,
    #[serde(skip)]
    pub host: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRegistration {
    pub id: String,
    pub bot: String,
    pub session: String,
    pub title: String,
    pub resource_tags: Vec<String>,
    pub started: i64,
    pub host: String,
}
impl WorkerRegistration {
    pub fn snapshot(&self, now: i64) -> wire::ActiveWorkerSnapshot<&str, &[String]> {
        wire::ActiveWorkerSnapshot {
            run_id: &self.session,
            task_title: &self.title,
            elapsed_sec: now.saturating_sub(self.started).max(0) as u64 / 1000,
            resource_tags: &self.resource_tags,
        }
    }

    pub fn conflicts(&self, kind: HostResourceKind) -> bool {
        self.resource_tags.iter().any(|tag| match kind {
            HostResourceKind::GpuExclusive => matches!(tag.as_str(), "heavy" | "gpu" | "godot"),
            HostResourceKind::HeavyBuildSlots => {
                matches!(tag.as_str(), "heavy" | "cargo" | "electron")
            }
            HostResourceKind::DesktopForeground => false,
            HostResourceKind::AudioRealtime => matches!(tag.as_str(), "heavy" | "audio"),
            HostResourceKind::LocalPort(n) => {
                tag.strip_prefix("port:")
                    .and_then(|p| p.parse::<u16>().ok())
                    == Some(n)
            }
        })
    }
}
pub struct LeaseRequest<'a> {
    pub holder: &'a str,
    pub run: &'a str,
    pub resource: HostResourceKind,
    pub now: i64,
    pub ttl_ms: u64,
    pub host: &'a str,
    pub approved: bool,
    pub wait: bool,
}
#[derive(Debug)]
pub struct LeaseChange {
    pub lease: StoredLease,
    pub affected: Vec<String>,
}
fn sql_json<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    col: usize,
) -> rusqlite::Result<T> {
    serde_json::from_str(&row.get::<_, String>(col)?).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, Box::new(e))
    })
}
fn lease(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredLease> {
    Ok(StoredLease {
        id: row.get(0)?,
        resource: sql_json(row, 1)?,
        holder: row.get(2)?,
        run: row.get(3)?,
        token: row.get(4)?,
        state: match row.get::<_, String>(5)?.as_str() {
            "draining" => LeaseState::Draining,
            "active" => LeaseState::Active,
            "released" => LeaseState::Released,
            "expired" => LeaseState::Expired,
            "drain_timed_out" => LeaseState::DrainTimedOut,
            _ => return Err(rusqlite::Error::InvalidQuery),
        },
        created: row.get(6)?,
        drain_until: row.get(7)?,
        expires: row.get(8)?,
        heartbeat: row.get(9)?,
        host: row.get(10)?,
    })
}
const COLUMNS: &str = "SELECT id,resource,holder,run,token,state,created,drain_until,expires,heartbeat,holder_host FROM host_leases";
impl BusTransaction<'_> {
    pub fn active_leases(&self) -> Result<Vec<StoredLease>> {
        let mut stmt = self.sql.prepare_cached(&format!(
            "{COLUMNS} WHERE state IN ('active','draining') ORDER BY token"
        ))?;
        Ok(stmt
            .query_map([], lease)?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// Public queue order without exposing process or host identities.
    pub fn coordination_waiters(&self) -> Result<Vec<(HostResourceKind, String)>> {
        let mut q = self
            .sql
            .prepare_cached("SELECT resource,holder FROM lease_waiters ORDER BY seq")?;
        let rows = q.query_map([], |row| Ok((sql_json(row, 0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn coordination_leases(&self) -> Result<Vec<StoredLease>> {
        Ok(self
            .active_leases()?
            .into_iter()
            .filter(|lease| lease.resource != HostResourceKind::DesktopForeground)
            .collect())
    }

    pub fn lease(&self, id: &str) -> Result<Option<StoredLease>> {
        Ok(self
            .query_row(&format!("{COLUMNS} WHERE id=?1"), [id], lease)
            .optional()?)
    }
    pub fn workers(&self) -> Result<Vec<WorkerRegistration>> {
        self.read_workers(
            "SELECT id,bot,session,title,resource_tags,started,host FROM worker_registrations",
            [],
        )
    }
    pub fn workers_for(&self, bot: &str) -> Result<Vec<WorkerRegistration>> {
        self.read_workers(
            "SELECT id,bot,session,title,resource_tags,started,host FROM worker_registrations WHERE bot=?1",
            [bot],
        )
    }
    fn read_workers(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<WorkerRegistration>> {
        let mut stmt = self.sql.prepare_cached(sql)?;
        Ok(stmt
            .query_map(params, |r| {
                Ok(WorkerRegistration {
                    id: r.get(0)?,
                    bot: r.get(1)?,
                    session: r.get(2)?,
                    title: r.get(3)?,
                    resource_tags: sql_json(r, 4)?,
                    started: r.get(5)?,
                    host: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn finish_worker(&self, id: &str) -> Result<()> {
        if self.execute("DELETE FROM worker_registrations WHERE id=?1", [id])? != 0 {
            self.routing_changed.set(true);
        }
        Ok(())
    }
    /// Registration and lease reservation share the SQLite writer lock across hosts.
    pub fn worker_admissible(&self, w: &WorkerRegistration) -> Result<bool> {
        let mut clear = true;
        for l in self.active_leases()? {
            if l.holder != w.bot && w.conflicts(l.resource) {
                self.execute(
                    "INSERT OR IGNORE INTO lease_recipients(lease,bot,cleared) VALUES(?1,?2,1)",
                    params![l.id, w.bot],
                )?;
                clear = false;
            }
        }
        Ok(clear)
    }
    pub fn register_worker(&self, w: &WorkerRegistration) -> Result<bool> {
        let clear = self.worker_admissible(w)?;
        if clear {
            self.execute("INSERT INTO worker_registrations(id,bot,session,title,resource_tags,started,host) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![w.id,w.bot,w.session,w.title,serde_json::to_string(&w.resource_tags).map_err(|_|wire::INVALID)?,w.started,w.host])?;
            self.routing_changed.set(true);
        }
        Ok(clear)
    }
    pub fn request_lease(&self, r: &LeaseRequest<'_>) -> Result<Option<LeaseChange>> {
        if r.resource == HostResourceKind::DesktopForeground {
            return Err("LEASE_DESKTOP_HOST_REQUIRED".into());
        }
        self.reserve_lease(r)
    }

    pub(super) fn reserve_lease(&self, r: &LeaseRequest<'_>) -> Result<Option<LeaseChange>> {
        if r.ttl_ms == 0
            || r.ttl_ms > if r.approved { 1_800_000 } else { 900_000 }
            || r.resource == HostResourceKind::LocalPort(0)
        {
            return Err("LEASE_INVALID_WINDOW".into());
        }
        let resource = serde_json::to_string(&r.resource).map_err(|_| wire::INVALID)?;
        let held:bool=self.query_row("SELECT EXISTS(SELECT 1 FROM host_leases WHERE resource=?1 AND state IN ('active','draining'))",[&resource],|r|r.get(0))?;
        let head: Option<(String, String)> = self
            .query_row(
                "SELECT holder,run FROM lease_waiters WHERE resource=?1 ORDER BY seq LIMIT 1",
                [&resource],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if held || head.is_some_and(|(h, e)| h != r.holder || e != r.run) {
            if r.wait {
                self.execute("INSERT OR IGNORE INTO lease_waiters(resource,holder,run,ttl,host) VALUES(?1,?2,?3,?4,?5)",params![resource,r.holder,r.run,r.ttl_ms,r.host])?;
            }
            return Ok(None);
        }
        self.execute(
            "DELETE FROM lease_waiters WHERE resource=?1 AND holder=?2 AND run=?3",
            params![resource, r.holder, r.run],
        )?;
        let id = wire::new_id()?;
        let token:u64=self.query_row("UPDATE bus_fencing_seq SET token=token+1 WHERE singleton=1 AND token<9223372036854775807 RETURNING token",[],|r|r.get(0))?;
        let mut affected: Vec<_> = self
            .workers()?
            .into_iter()
            .filter(|w| w.bot != r.holder && w.conflicts(r.resource))
            .map(|w| w.bot)
            .collect();
        affected.sort();
        affected.dedup();
        let state = if affected.is_empty() {
            "active"
        } else {
            "draining"
        };
        self.execute("INSERT INTO host_leases(id,resource,holder,run,token,state,created,drain_until,expires,heartbeat,holder_host) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?7,?10)",params![id,resource,r.holder,r.run,token,state,r.now,r.now.saturating_add(90_000),r.now.saturating_add(r.ttl_ms as i64),r.host])?;
        for bot in &affected {
            self.execute(
                "INSERT INTO lease_recipients(lease,bot) VALUES(?1,?2)",
                params![id, bot],
            )?;
        }
        self.audit(
            r.now,
            if affected.is_empty() {
                "lease_granted"
            } else {
                "lease_draining"
            },
            &id,
            r.holder,
        )?;
        Ok(Some(LeaseChange {
            lease: self.lease(&id)?.ok_or(wire::INVALID)?,
            affected,
        }))
    }
    pub fn acknowledge_clear(&self, id: &str, token: u64, bot: &str, now: i64) -> Result<bool> {
        let l = self.lease(id)?.ok_or("LEASE_NOT_FOUND")?;
        if l.token != token
            || l.state != LeaseState::Draining
            || l.expires <= now
            || l.drain_until <= now
            || l.heartbeat <= now.saturating_sub(60_000)
        {
            return Ok(false);
        }
        if self.workers()?.iter().any(|w| {
            w.bot == bot
                && (w.conflicts(l.resource) || w.conflicts(HostResourceKind::HeavyBuildSlots))
        }) {
            return Err("LEASE_WORKERS_STILL_ACTIVE".into());
        }
        if self.execute(
            "UPDATE lease_recipients SET cleared=1 WHERE lease=?1 AND bot=?2 AND cleared=0",
            params![id, bot],
        )? == 0
        {
            return Ok(false);
        }
        let granted=self.execute("UPDATE host_leases SET state='active' WHERE id=?1 AND NOT EXISTS(SELECT 1 FROM lease_recipients WHERE lease=?1 AND cleared=0)",[id])?==1;
        if granted {
            self.audit(now, "lease_granted", id, &l.holder)?;
        }
        Ok(granted)
    }
    pub fn heartbeat_holder(&self, holder: &str, run: &str, host: &str, now: i64) -> Result<()> {
        self.execute("UPDATE host_leases SET heartbeat=?4 WHERE holder=?1 AND run=?2 AND holder_host=?3
            AND state IN ('draining','active') AND expires>?4 AND heartbeat<=?4-30000 AND heartbeat>?4-60000
            AND (state='active' OR drain_until>?4)",params![holder,run,host,now])?;
        Ok(())
    }
    pub fn heartbeat(
        &self,
        id: &str,
        token: u64,
        holder: &str,
        run: &str,
        now: i64,
    ) -> Result<bool> {
        Ok(self.execute("UPDATE host_leases SET heartbeat=?5 WHERE id=?1 AND token=?2 AND holder=?3 AND run=?4 AND state IN ('draining','active') AND expires>?5 AND heartbeat>?5-60000 AND (state='active' OR drain_until>?5)",params![id,token,holder,run,now])?==1)
    }
    pub fn release(
        &self,
        id: &str,
        token: u64,
        holder: Option<&str>,
        now: i64,
    ) -> Result<Option<LeaseChange>> {
        let l = self.lease(id)?.ok_or("LEASE_NOT_FOUND")?;
        if l.resource == HostResourceKind::DesktopForeground {
            return Err("LEASE_DESKTOP_QUIESCENCE_REQUIRED".into());
        }
        if token < l.token || !matches!(l.state, LeaseState::Active | LeaseState::Draining) {
            return Ok(None);
        }
        if token != l.token || holder.is_some_and(|h| h != l.holder) {
            return Err("LEASE_NOT_OWNED".into());
        }
        self.end_lease(l, "released", now).map(Some)
    }
    pub(super) fn end_lease(
        &self,
        mut l: StoredLease,
        state: &str,
        now: i64,
    ) -> Result<LeaseChange> {
        self.execute(
            "UPDATE host_leases SET state=?2 WHERE id=?1",
            params![l.id, state],
        )?;
        self.audit(
            now,
            if state == "drain_timed_out" {
                "drain_timed_out"
            } else {
                "host.lease.released"
            },
            &l.id,
            &l.holder,
        )?;
        l.state = match state {
            "expired" => LeaseState::Expired,
            "drain_timed_out" => LeaseState::DrainTimedOut,
            _ => LeaseState::Released,
        };
        let mut stmt = self
            .sql
            .prepare_cached("SELECT bot FROM lease_recipients WHERE lease=?1 ORDER BY bot")?;
        let affected = stmt
            .query_map([&l.id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(LeaseChange { lease: l, affected })
    }
    pub fn reclaim(
        &self,
        now: i64,
        mut orphan: impl FnMut(&StoredLease) -> bool,
    ) -> Result<Vec<LeaseChange>> {
        let mut changes = Vec::new();
        for l in self.active_leases()? {
            // TTL fences input. A dead holder alone cannot prove OS input drained.
            if l.resource == HostResourceKind::DesktopForeground {
                continue;
            }
            let state = if l.state == LeaseState::Draining && now >= l.drain_until {
                "drain_timed_out"
            } else if now >= l.expires || l.heartbeat <= now.saturating_sub(60_000) || orphan(&l) {
                "expired"
            } else {
                continue;
            };
            changes.push(self.end_lease(l, state, now)?);
        }
        Ok(changes)
    }
}

impl BusTransaction<'_> {
    /// Consider FIFO heads only where the reservation was released in this transaction.
    pub fn promote_waiters(
        &self,
        now: i64,
        mut eligible: impl FnMut(&str, &str, &str) -> bool,
    ) -> Result<Vec<LeaseChange>> {
        let mut changes = Vec::new();
        let mut q = self.sql.prepare_cached(
            "SELECT resource,holder,run,ttl,seq,host FROM lease_waiters ORDER BY seq",
        )?;
        let rows = q
            .query_map([], |r| {
                Ok((
                    sql_json(r, 0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (resource, holder, run, ttl_ms, seq, host) in rows {
            if !eligible(&holder, &run, &host) {
                self.execute("DELETE FROM lease_waiters WHERE seq=?1", [seq])?;
                self.audit(now, "lease_waiter_expired", &run, &holder)?;
                continue;
            }
            if let Some(mut c) = self.request_lease(&LeaseRequest {
                holder: &holder,
                host: &host,
                run: &run,
                resource,
                now,
                ttl_ms,
                approved: true,
                wait: false,
            })? {
                if c.lease.state == LeaseState::Active {
                    c.affected.push(holder);
                }
                changes.push(c);
            }
        }
        Ok(changes)
    }
}
