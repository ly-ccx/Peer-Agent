//! Keep the caller's acknowledgement in the same transaction as admission.
//! A lookup is observational even after a crash between COMMIT and the reply.
use super::*;
use crate::matter::{MatterQuery, MatterRead, MatterStore, MatterStoreResult as Stored};
use peer_protocol::delivery_receipt::{
    CONTINUE_MATTER_WORKER as METHOD, ContinuationOrigin, ContinuationReceipt, FollowupKey,
    followup_digest,
};

const OWNER: &str = "owner:desktop";

fn fingerprint(origin: &ContinuationOrigin) -> Stored<String> {
    Ok(hash(&serde_json::to_vec(&(METHOD, OWNER, origin))?))
}

impl MatterQuery<Option<ContinuationReceipt>> {
    pub fn original_continuation(key: FollowupKey) -> Self {
        Self::new(move |r| r.continuation(&key))
    }
}

impl MatterRead<'_> {
    fn continuation(&self, k: &FollowupKey) -> Stored<Option<ContinuationReceipt>> {
        let previous = k.predecessor_epoch().ok_or(E::Invalid)?;
        if self.scope != k.workspace_id
            || self.version != 10
            || self.matter_logical_parent(&k.registration_id, &k.matter_id)?
                != k.logical_conversation_id
            || !self
                .db
                .prepare("SELECT 1 FROM caller WHERE bot=?")?
                .exists([&k.registration_id])?
        {
            return Err(E::SessionOwned);
        }
        let existing: Option<(String, String, String, String, String)> = self
            .db
            .query_row(
                "SELECT method,state,subject_id,fingerprint,receipt_json FROM control_operations
              WHERE scope=? AND principal=? AND operation_id=?",
                params![self.scope, OWNER, k.operation_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((method, status, target, digest, raw)) = existing else {
            if self.db.prepare("SELECT 1 FROM matter_idempotency WHERE scope=? AND operation_id=?
                UNION ALL SELECT 1 FROM worker_deliveries WHERE delivery_id=?
                UNION ALL SELECT 1 FROM input_admissions WHERE input_id=? AND logical_conversation_id=?")?
                .exists(params![self.scope,k.operation_id,k.operation_id,k.operation_id,k.logical_conversation_id])?
            { return Err(E::OperationConflict); }
            return Ok(None);
        };
        if method != METHOD || status != "committed" || target != k.session_id {
            return Err(E::OperationConflict);
        }
        let answer: ContinuationReceipt = serde_json::from_str(&raw)?;
        if !answer.matches(k) || fingerprint(&answer.original)? != digest {
            return Err(E::OperationConflict);
        }
        // The claim can have been delivered or failed since admission. Only
        // immutable identities and the original payload belong to this answer.
        let (body,sha):(String,String)=self.db.query_row(
            "SELECT d.body_text,d.body_sha256 FROM worker_deliveries d
             JOIN matter_runs r ON r.scope=d.scope AND r.matter_id=d.matter_id AND r.run_id=d.run_id
                AND r.epoch=d.target_epoch AND r.session_id=d.target_id
             JOIN dispatch_preparations p ON p.run_id=r.run_id AND p.scope=r.scope AND p.matter_id=r.matter_id
                AND p.epoch=r.epoch AND p.session_id=r.session_id AND p.state='committed'
             JOIN matter_runs old ON old.scope=r.scope AND old.matter_id=r.matter_id AND old.session_id=r.session_id
                AND old.epoch=?1 AND old.state='settled' AND old.run_id=?2
             WHERE d.delivery_id=?3 AND d.scope=?4 AND d.matter_id=?5 AND d.target_id=?6 AND d.run_id=?7
                AND d.seq=?8 AND d.target_epoch=?9 AND d.target_kind='matter_run' AND d.sender_kind='user'
                AND d.sender_ref='owner' AND d.intent='followup' AND d.attachments_json='[]'
                AND d.delivery_mode='queued_for_next_turn'",
             params![previous,k.run_id,k.operation_id,self.scope,k.matter_id,k.session_id,answer.reserved_run_id,
                     answer.queue_seq,answer.reserved_epoch],|r|Ok((r.get(0)?,r.get(1)?)))?;
        if v11::body_sha256_hex(&body) != sha
            || followup_digest(&body, &[]) != answer.original.content_sha256
        {
            return Err(E::OperationConflict);
        }
        Ok(Some(answer))
    }
}

impl MatterStore {
    pub fn reserve_matter_continuation<G>(
        &self,
        cmd: &MatterRedispatch<'_>,
        desktop: Option<&ContinuationOrigin>,
        pin: impl FnOnce() -> Option<G>,
    ) -> Checked<RedispatchReceipt> {
        let d = cmd.delivery;
        if self.registration.is_none() {
            return Err(Issue::Stale);
        }
        self.pinned_command(
            &d.scope,
            || pin().ok_or(Issue::Stale),
            |tx| {
                if let Some(origin) = desktop {
                    let k = &origin.key;
                    if !origin.valid()
                        || d.sender_kind != Sender::User
                        || d.delivery_id != k.operation_id
                        || d.target_id != k.session_id
                        || d.matter_id.as_ref() != Some(&k.matter_id)
                        || k.run_id != cmd.run
                        || k.predecessor_epoch() != Some(cmd.epoch)
                        || followup_digest(&d.body_text, &[]) != origin.content_sha256
                        || tx.continuation(k)?.is_some()
                    {
                        return Err(Issue::Stale);
                    }
                }
                let receipt = tx.redispatch_matter_worker(cmd)?;
                if let Some(origin) = desktop {
                    let answer = ContinuationReceipt {
                        original: origin.clone(),
                        reserved_run_id: receipt.run.clone(),
                        reserved_epoch: receipt.epoch.to_string(),
                        queue_seq: receipt.seq.to_string(),
                    };
                    let n = tx.db.execute(
                        "INSERT INTO control_operations
                        (scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
                        VALUES(?,?,?,?,?,'committed',?,?,?) ON CONFLICT DO NOTHING",
                        params![
                            d.scope, OWNER, d.delivery_id, METHOD, fingerprint(origin)?,
                            d.target_id, serde_json::to_string(&answer)?,
                            tx.fence.ok_or(Issue::Stale)?.now
                        ],
                    )?;
                    if n != 1 || tx.continuation(&origin.key)?.as_ref() != Some(&answer) {
                        return Err(Issue::Delivery);
                    }
                }
                Ok(receipt)
            },
            |_| {},
        )
    }
}
