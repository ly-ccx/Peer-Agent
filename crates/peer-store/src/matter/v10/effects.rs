//! Typed effects committed with the Matter change. Execution requests retain
//! immutable arguments and use control_operations as their only state machine.
use super::*;
use crate::matter::{MatterStoreError as E, MatterStoreResult as Stored, MatterWrite};

impl MatterWrite<'_> {
    fn subject(&self, matter: &str, activity: &str) -> Stored<(Fence<'_>, String)> {
        let f = self.fence.ok_or(E::Unavailable)?;
        f.check(self.db).map_err(|_| E::Unavailable)?;
        let l=self.db.query_row("SELECT logical_conversation_id FROM matter_documents m JOIN matter_activities a USING(matter_id) WHERE m.scope=? AND m.matter_id=? AND a.activity_id=?",params![self.scope,matter,activity],|r|r.get(0)).optional()?.ok_or(E::NotFound)?;
        Ok((f, l))
    }
    pub fn request_dispatch(&self, matter: &str, activity: &str, body: &Value) -> Stored<()> {
        self.request_effect(matter, activity, "dispatch_run", body)
    }
    pub fn request_stop(&self, matter: &str, activity: &str) -> Stored<()> {
        self.request_effect(matter, activity, "stop_run", &json!({}))
    }
    fn request_effect(
        &self,
        matter: &str,
        activity: &str,
        method: &str,
        body: &Value,
    ) -> Stored<()> {
        let (f, _) = self.subject(matter, activity)?;
        let digest = hash(
            json!([self.scope, method, matter, activity, body])
                .to_string()
                .as_bytes(),
        );
        self.db.execute(
            "INSERT INTO control_operations VALUES(?,'matter-execution',?,?,?,'pending',?,NULL,?)",
            params![self.scope, activity, method, digest, matter, f.now],
        )?;
        self.db.execute(
            "INSERT INTO execution_requests(scope,operation_id,request_json) VALUES(?,?,?)",
            params![self.scope, activity, body.to_string()],
        )?;
        Ok(())
    }
    pub fn queue_memory_delivery(&self, matter: &str, activity: &str, body: &Value) -> Stored<()> {
        self.subject(matter, activity)?;
        self.db.execute(
            "INSERT INTO memory_delivery_candidates VALUES(?,?,?,'pending')",
            params![activity, matter, body.to_string()],
        )?;
        Ok(())
    }
    pub fn publish_card(
        &self,
        matter: &str,
        activity: &str,
        kind: &str,
        body: &Value,
    ) -> Stored<()> {
        if !matches!(kind, "decision_gate" | "delivery") {
            return Err(E::Invalid);
        }
        let (f, l) = self.subject(matter, activity)?;
        let payload = json!({"matterId":matter,"activityId":activity,"kind":kind,"card":body,"createdAt":crate::lease::stamp(f.now).map_err(|_|E::Invalid)?});
        v10_timeline::enqueue(self.db, f, &l, kind, activity, "card", &payload)
            .map_err(|_| E::Unavailable)?;
        Ok(())
    }
    pub fn notify_task(&self, matter: &str, activity: &str, body: &Value) -> Stored<()> {
        let (f, l) = self.subject(matter, activity)?;
        let run:Option<(String,i64,i64)>=self.db.query_row("SELECT r.run_id,r.epoch,r.version FROM matters m JOIN matter_runs r ON m.matter_id=r.matter_id AND m.active_run_id=r.run_id AND m.brief_revision=r.brief_revision WHERE m.scope=? AND m.matter_id=? AND r.state IN ('running','waiting')",params![self.scope,matter],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let payload = json!({"matterId":matter,"activityId":activity,"notice":body});
        if let Some((key, epoch, version)) = run {
            let operation = format!("notice:{activity}");
            Run {
                matter,
                run: &key,
                epoch,
                version,
            }
            .mail(
                self.db,
                Operation {
                    fence: f,
                    key: &operation,
                },
                "notice",
                None,
                &payload,
            )
            .map_err(|_| E::Unavailable)?;
        } else {
            v10_timeline::enqueue(self.db, f, &l, "activity", activity, "notice", &payload)
                .map_err(|_| E::Unavailable)?;
        }
        Ok(())
    }
}
