//! Wait commands share a transaction with their delivery and parent revision.
//! The caller can observe a scope but has no access to a general Matter writer.
use super::*;
use crate::matter::{
    MatterRead, MatterStoreError as StoreError, MatterStoreResult as Stored, MatterWrite,
    event_waits::EventWait,
};

pub struct WaitLedger<'a> {
    home: &'a Path,
}
pub struct WaitTransaction<'a> {
    write: MatterWrite<'a>,
    fence: Option<Fence<'a>>,
    bot: Option<&'a str>,
    pending: std::cell::RefCell<std::collections::BTreeSet<(String, u64)>>,
}
impl<'a> std::ops::Deref for WaitTransaction<'a> {
    type Target = MatterRead<'a>;
    fn deref(&self) -> &Self::Target {
        &self.write
    }
}
fn unavailable(_: impl Sized) -> StoreError {
    StoreError::Unavailable
}

impl<'a> WaitLedger<'a> {
    pub fn new(home: &'a Path) -> Self {
        Self { home }
    }
    pub fn read<T>(
        &self,
        ws: &str,
        query: impl FnOnce(Option<&MatterRead<'_>>) -> Stored<T>,
    ) -> Stored<T> {
        if let Ok(actor) = super::actor::actor_for(self.home) {
            let mut out: Option<Stored<T>> = None;
            actor
                .read_compat(None, |conn| {
                    let res: Stored<T> = (|| {
                        let tx = conn.unchecked_transaction()?;
                        query(Some(&MatterRead {
                            db: &tx,
                            scope: ws,
                            version: 10,
                        }))
                    })();
                    out = Some(res);
                    Ok(())
                })
                .map_err(unavailable)?;
            return out.ok_or(StoreError::Unavailable)?;
        }
        let k = MatterKernelV10::open_live(self.home).map_err(unavailable)?;
        k.admit(None)?;
        let tx = k.db.unchecked_transaction()?;
        query(Some(&MatterRead {
            db: &tx,
            scope: ws,
            version: 10,
        }))
    }
    pub fn armed(&self, ws: &str, source: Option<&str>) -> Stored<Vec<EventWait>> {
        self.read(ws, |read| {
            let read = read.ok_or(StoreError::Unavailable)?;
            let mut waits = read.waits(None, Some("armed"), source, 0, -1)?;
            if !read
                .db
                .prepare("SELECT 1 FROM workspace_writer WHERE workspace_id=? AND mode='active'")?
                .exists([ws])?
            {
                waits.retain(|w| w.matter_id.is_none());
            }
            Ok(waits)
        })
    }
    pub fn write<T, E: From<StoreError>>(
        &self,
        ws: &str,
        bot: Option<&str>,
        apply: impl FnOnce(&WaitTransaction<'_>) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let mut k = MatterKernelV10::open_live(self.home).map_err(unavailable)?;
        k.admit(bot)?;
        let now = chrono::Utc::now().timestamp_millis();
        let lease = crate::HostLeaseStore::new(self.home)
            .inspect(ws)
            .map_err(unavailable)?;
        let state = k.workspace_writer_state(ws).map_err(unavailable)?;
        let fence = lease
            .as_ref()
            .zip(state.as_ref())
            .and_then(|(lease, state)| {
                (lease.pid == std::process::id()
                    && state.mode == WorkspaceMode::Active
                    && state.owner == lease.host_id
                    && state.lease_until > now)
                    .then_some(Fence {
                        workspace: ws,
                        owner: &lease.host_id,
                        generation: state.generation,
                        now,
                    })
            });
        let tx =
            k.db.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(StoreError::from)?;
        let write = MatterWrite {
            fence,
            read: MatterRead {
                db: &tx,
                scope: ws,
                version: 10,
            },
            hook: None,
        };
        let command = WaitTransaction {
            write,
            fence,
            bot,
            pending: Default::default(),
        };
        let result = apply(&command)?;
        if !command.pending.borrow().is_empty() {
            return Err(StoreError::Invalid.into());
        }
        tx.commit().map_err(StoreError::from)?;
        Ok(result)
    }
}

impl WaitTransaction<'_> {
    pub fn can_process(&self, w: &EventWait) -> bool {
        w.matter_id.is_none() || self.fence.is_some()
    }
    fn bound(&self, id: &str) -> Stored<Fence<'_>> {
        let f = self.fence.ok_or(StoreError::Unavailable)?;
        f.check(self.db).map_err(unavailable)?;
        if !self
            .db
            .prepare("SELECT 1 FROM matters WHERE scope=? AND matter_id=? AND owner_bot_id=?")?
            .exists(params![self.scope, id, self.bot])?
        {
            return Err(StoreError::NotFound);
        }
        Ok(f)
    }
    fn verify(&self, w: &EventWait) -> Stored<()> {
        let saved = self.wait(&w.wait_id)?;
        if w.matter_id != saved.matter_id
            || w.bot_id != self.scope
            || w.conversation_id != saved.conversation_id
            || w.source_id != saved.source_id
            || w.kind != saved.kind
        {
            return Err(StoreError::Invalid);
        }
        if let Some(id) = &w.matter_id {
            self.bound(id)?;
        }
        Ok(())
    }
    pub fn arm_wait(&self, w: &EventWait) -> Stored<()> {
        if let Some(id) = &w.matter_id {
            self.bound(id)?;
        }
        self.write.arm_wait(w)?;
        if w.matter_id.is_some() {
            self.pending
                .borrow_mut()
                .insert((w.wait_id.clone(), w.version));
        }
        Ok(())
    }
    pub fn advance_cursor(&self, w: &EventWait) -> Stored<()> {
        self.verify(w)?;
        self.write.advance_cursor(w)
    }
    pub fn finish_wait(&self, w: &EventWait) -> Stored<()> {
        self.verify(w)?;
        self.write.finish_wait(w)?;
        if w.matter_id.is_some() {
            self.pending
                .borrow_mut()
                .insert((w.wait_id.clone(), w.version));
        }
        Ok(())
    }
    pub fn record_wait_receipt(
        &self,
        principal: &str,
        method: &str,
        digest: &str,
        receipt: &Value,
        now: i64,
    ) -> Stored<()> {
        if !matches!(method, "project.wait.create" | "project.wait.cancel") {
            return Err(StoreError::Invalid);
        }
        let saved = self.wait(
            receipt["wait"]["waitId"]
                .as_str()
                .ok_or(StoreError::Invalid)?,
        )?;
        self.verify(&saved)?;
        if json!(saved) != receipt["wait"] {
            return Err(StoreError::Invalid);
        }
        self.write
            .record_wait_receipt(principal, method, digest, receipt, now)
    }
    pub fn enqueue_bot_wait(&self, w: &EventWait, payload: &Value) -> Stored<()> {
        self.verify(w)?;
        if w.matter_id.is_some() || !matches!(w.status.as_str(), "expired" | "fired") {
            return Err(StoreError::Invalid);
        }
        self.write.enqueue_bot_wait(w, payload)
    }
    pub fn mark_bot_wake(&self, id: &str, state: &str) -> Stored<()> {
        self.write.mark_bot_wake(id, state)
    }
    pub fn receive_wait_delivery(
        &self,
        source: &str,
        id: &str,
        digest: &str,
        now: i64,
    ) -> Stored<bool> {
        if !self.db.prepare("SELECT 1 FROM event_waits WHERE scope=? AND source_id=? AND (matter_id IS NULL OR ?=1)")?.exists(params![self.scope,source,self.fence.is_some()])?{
            return Err(StoreError::Unavailable);
        }
        self.write.receive_wait_delivery(source, id, digest, now)
    }

    pub fn record_parent(&self, w: &EventWait, revision: u64) -> Stored<u64> {
        self.verify(w)?;
        let id = w.matter_id.as_deref().ok_or(StoreError::Invalid)?;
        let f = self.bound(id)?;
        if !self
            .pending
            .borrow()
            .contains(&(w.wait_id.clone(), w.version))
        {
            return Err(StoreError::Invalid);
        }
        let saved = self.wait(&w.wait_id)?;
        if saved.status != w.status || saved.version != w.version {
            return Err(StoreError::Invalid);
        }
        let (logical,seq):(String,i64)=self.db.query_row("UPDATE matters SET revision=revision+1,activity_seq=activity_seq+1,changed_at=? WHERE scope=? AND matter_id=? AND revision=? AND status NOT IN ('delivered','cancelled') RETURNING logical_conversation_id,activity_seq",
            params![f.now,self.scope,id,revision],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let key = format!("wait:{}:{}", w.wait_id, w.version);
        let op = Operation {
            fence: f,
            key: &key,
        };
        let body = json!({"waitId":w.wait_id,"version":w.version,"status":w.status,"matterId":id,"kind":w.kind});
        self.db.execute("INSERT INTO matter_activities(activity_id,matter_id,seq,kind,actor_kind,body,payload_json,operation_id,created_at) VALUES(?,?,?,'status_changed','host',?,?,?,?)",
            params![op.scoped(),id,seq,format!("wait_{}",w.status),body.to_string(),key,w.updated_at])?;
        if matches!(w.status.as_str(), "expired" | "fired") {
            let run:Option<(String,i64,i64)>=self.db.query_row("SELECT r.run_id,r.epoch,r.version FROM matters m JOIN matter_runs r ON m.matter_id=r.matter_id AND m.active_run_id=r.run_id AND m.brief_revision=r.brief_revision WHERE m.scope=? AND m.matter_id=? AND r.state IN ('running','waiting')",params![self.scope,id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
            if let Some((run, epoch, version)) = run {
                Run {
                    matter: id,
                    run: &run,
                    epoch,
                    version,
                }
                .mail(self.db, op, "notice", None, &body)
                .map_err(unavailable)?;
            } else {
                v10_timeline::enqueue(self.db, f, &logical, "wait", &key, "notice", &body)
                    .map_err(unavailable)?;
            }
        }
        f.advance(self.db).map_err(unavailable)?;
        if !self
            .pending
            .borrow_mut()
            .remove(&(w.wait_id.clone(), w.version))
        {
            return Err(StoreError::Invalid);
        }
        Ok(revision + 1)
    }
}

pub(in crate::matter) fn suppress_wait_notices(db: &Connection, ws: &str, id: &str) -> Stored<()> {
    let mut q=db.prepare("SELECT deterministic_message_id,entity_id FROM timeline_outbox WHERE entity_kind='wait' AND purpose='notice' AND state='pending' AND payload_json->>'waitId' IN (SELECT wait_id FROM event_waits WHERE scope=? AND matter_id=?)")?;
    let rows = q
        .query_map(params![ws, id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (msg, key) in rows {
        let body = json!({"tombstone":true,"reason":"matter_closed","ref":key}).to_string();
        db.execute("UPDATE timeline_outbox SET payload_json=?,payload_digest=?,version=version+1 WHERE deterministic_message_id=? AND state='pending'",params![body,hash(body.as_bytes()),msg])?;
    }
    Ok(())
}
