//! Provisional worker observations share the execution lease. They invalidate
//! a projection without changing the business revision or resume CAS.
use super::*;
use crate::matter::{Activity, MatterStoreError as E, MatterStoreResult as Stored, MatterWrite};
use peer_protocol::runtime_harness::WorkerEvent;

impl MatterWrite<'_> {
    pub fn worker_progress(
        &self,
        run: &str,
        epoch: u64,
        token: i64,
        event: &WorkerEvent<'_>,
    ) -> Stored<()> {
        let f = self.fence.ok_or(E::Unavailable)?;
        f.check(self.db).map_err(|_| E::Unavailable)?;
        let encoded = serde_json::to_string(event)?;
        if encoded.len() > 8192 {
            return Err(E::Invalid);
        }
        let changed=self.db.execute("UPDATE worker_checkpoints SET progress_json=json_set(progress_json,'$.workerEvents',
            json_insert(CASE WHEN json_array_length(progress_json,'$.workerEvents')>=16 THEN json_remove(progress_json->'workerEvents','$[0]')
            ELSE coalesce(progress_json->'workerEvents','[]') END,'$[#]',json(?)))
            WHERE run_id=? AND EXISTS(SELECT 1 FROM worker_plan_heads h JOIN authorized_run_slots r USING(run_id)
            JOIN matter_run_leases l USING(run_id,matter_id)
            WHERE h.run_id=worker_checkpoints.run_id AND r.scope=? AND r.epoch=? AND r.state='running'
            AND l.follow_up_epoch=r.epoch AND l.fencing_token=? AND l.state='active' AND l.heartbeat_at_ms+l.ttl_ms>?)",
            params![encoded,run,self.scope,epoch,token,f.now])?;
        if changed != 1 {
            return Err(E::OperationConflict);
        }
        Ok(())
    }

    pub(in crate::matter) fn worker_transition(
        &self,
        matter: &str,
        run: &str,
        from: &str,
        to: &str,
    ) -> Stored<()> {
        let f = self.fence.ok_or(E::Unavailable)?;
        let key = id();
        self.activity(matter,&mut Activity{
            activity_id:key.clone(),seq:0,kind:"status_changed".into(),actor_kind:"host".into(),body:String::new(),
            payload:json!({"runId":run,"previousState":if from=="queued"{"queued"}else{"running"},
              "previousHostStatus":from,"from":from,"to":to,"hostStatus":to,"state":"running"}),
            operation_id:key,created_at:crate::lease::stamp(f.now).map_err(|_|E::Invalid)?
        })
    }
}
