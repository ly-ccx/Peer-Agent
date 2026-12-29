//! An initially activated, still running Peer worker can retain an ordinary
//! follow-up. This command cannot resume a worker, steer it or issue a ticket.
use super::*;
use crate::{PeerEndpoint, matter::MatterStore};
use peer_protocol::delivery_receipt::{
    FollowupDecision as Decision, FollowupKey, FollowupReceipt, MATTER_FOLLOWUP, MatterFollowup,
};
use rusqlite::OptionalExtension;
use v11::{DeliveryEngineKind::Peer, DeliveryHeadState, DeliveryTargetKind::MatterRun};

const OWNER: &str = "owner:desktop";

pub(super) fn fingerprint(req: &MatterFollowup) -> Stored<String> {
    Ok(hash(&serde_json::to_vec(&(MATTER_FOLLOWUP, OWNER, req))?))
}

impl MatterQuery<Option<FollowupReceipt>> {
    pub fn original_followup(key: FollowupKey) -> Self {
        Self::new(move |r| r.followup_answer(&key, None))
    }
    pub fn replay_followup(req: &MatterFollowup) -> Stored<Self> {
        let key = req.origin.key.clone();
        let fp = fingerprint(req)?;
        Ok(Self::new(move |r| r.followup_answer(&key, Some(&fp))))
    }
}

impl MatterRead<'_> {
    pub(super) fn followup_answer(
        &self,
        k: &FollowupKey,
        expected: Option<&str>,
    ) -> Stored<Option<FollowupReceipt>> {
        if !k.valid() || k.workspace_id!=self.scope || !self.db.prepare(
            "SELECT 1 FROM matters m JOIN logical_conversations l ON l.workspace_id=m.scope AND l.bot_id=m.owner_bot_id
                AND l.logical_conversation_id=m.logical_conversation_id
             WHERE m.scope=? AND m.matter_id=? AND m.logical_conversation_id=? AND m.owner_bot_id=? AND m.owner_bot_id=(SELECT bot FROM caller)")?
            .exists(params![self.scope,k.matter_id,k.logical_conversation_id,k.registration_id])? {
            return Err(E::SessionOwned)
        }
        let prior: Option<(String, String, String, String, String)> = self
            .db
            .query_row(
                "SELECT method,state,subject_id,fingerprint,receipt_json FROM control_operations
             WHERE scope=? AND principal=? AND operation_id=?",
                params![self.scope, OWNER, k.operation_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((method, state, target, fp, raw)) = prior else {
            if self
                .db
                .prepare(
                    "SELECT 1 FROM matter_idempotency WHERE scope=? AND operation_id=?
                UNION ALL SELECT 1 FROM worker_deliveries WHERE delivery_id=?
                UNION ALL SELECT 1 FROM input_admissions WHERE input_id=? AND logical_conversation_id=?",
                )?
                .exists(params![self.scope, k.operation_id, k.operation_id,k.operation_id,k.logical_conversation_id])?
            {
                return Err(E::OperationConflict);
            }
            return Ok(None);
        };
        if method != MATTER_FOLLOWUP
            || state != "committed"
            || target != k.run_id
            || expected.is_some_and(|v| v != fp)
        {
            return Err(E::OperationConflict);
        }
        let record: Value = serde_json::from_str(&raw)?;
        let receipt: FollowupReceipt = serde_json::from_value(record["answer"].clone())?;
        if receipt.origin.key != *k {
            return Err(E::OperationConflict);
        }
        let source = &record["source"];
        let opening = self
            .opening(
                &k.matter_id,
                source["operation"].as_str().ok_or(E::Invalid)?,
            )?
            .ok_or(E::Invalid)?;
        if !receipt.matches(k)
            || opening.decision.as_deref() != Some("consumed")
            || !opening.local
            || source["issued"] != hash(opening.command.to_string().as_bytes())
            || opening.command["session"] != k.session_id
            || opening.command["run"] != k.run_id
            || !matches!(&receipt.decision, Decision::QueuedForNextTurn { .. })
                && source["headState"] != "effect_unknown"
            || record["request"] != fp
            || record["evidence"]
                != hash(serde_json::to_string(&(&fp, &receipt, &record["source"]))?.as_bytes())
        {
            return Err(E::Invalid);
        }
        Ok(Some(receipt))
    }
}

impl MatterRead<'_> {
    // Reading the plan and verifying it under the writer use the same
    // source conditions. The writer additionally pins the live endpoint.
    pub(super) fn active_opening(&self, original: &WorkerFollowup) -> Stored<OpeningRecord> {
        let p = &original.plan;
        let op = p["operation"].as_str().ok_or(E::Invalid)?;
        let issued = self.opening(&original.matter, op)?.ok_or(E::SessionOwned)?;
        let cmd = &issued.command;
        if !p["turn"].is_null()
            || !issued.local
            || issued.decision.as_deref() != Some("consumed")
            || p["phase"] != "running"
            || p["attempt"] != 1
            || !p["approval"].is_null()
            || !p["gate"].is_null()
            || !(p["approvalRequired"].is_null() || p["approvalRequired"] == false)
            || cmd["origin"] != p["selection"]["origin"]
            || cmd["session"] != original.session
            || cmd["checkpoint"] != p["version"]
            || cmd["version"] != p["runVersion"]
            || [
                "bot",
                "logical",
                "run",
                "plan",
                "execution",
                "writer",
                "generation",
                "lease",
                "prepared",
                "admission",
            ]
            .iter()
            .any(|key| cmd[*key] != p[*key])
            || cmd["until"]
                .as_i64()
                .is_none_or(|v| v <= chrono::Utc::now().timestamp_millis())
        {
            return Err(E::SessionOwned);
        }
        Ok(issued)
    }
}

impl MatterWrite<'_> {
    fn confirm_receiver(
        &self,
        original: &WorkerFollowup,
        req: &MatterFollowup,
        endpoint: &PeerEndpoint,
    ) -> Stored<Value> {
        self.verify_worker_followup(original)?;
        let p = &original.plan;
        let o = &req.origin;
        let k = &o.key;
        let op = p["operation"].as_str().ok_or(E::Invalid)?;
        let issued = self.active_opening(original)?;
        let cmd = &issued.command;
        if matches!(&o.sender,peer_protocol::delivery_receipt::FollowupSender::LocalOwner{writer} if cmd["writer"]!=*writer)
            || k.session_id != original.session
            || k.matter_id != original.matter
            || k.run_id != original.session
            || p["run"] != k.run_id
            || p["bot"] != k.registration_id
            || p["logical"] != k.logical_conversation_id
            || p["conversation"] != o.conversation_id
            || p["plan"] != o.plan_id
            || p["initial"] != o.attempt_id
            || p["execution"] != o.execution_generation
            || p["revision"].to_string() != o.matter_revision
            || p["brief"].to_string() != o.brief_revision
            || p["version"].to_string() != o.checkpoint_version
            || cmd["native"] != json!(endpoint.identity)
            || cmd["owner"] != json!(endpoint.owner)
        {
            return Err(E::SessionOwned);
        }
        // Refer to the immutable opening proof, never a reusable permit.
        Ok(json!({
            "operation":op, "issued":hash(cmd.to_string().as_bytes()),
            "headState":original.head.as_ref().map(|h|h.state.as_str()),
            "slotPhase":original.slot.slot_phase.as_str(),
            "policy":original.slot.drain_policy.as_str()
        }))
    }

    fn enqueue_followup(
        &self,
        original: &WorkerFollowup,
        req: &MatterFollowup,
        endpoint: &PeerEndpoint,
        attachments_json: String,
        now_ms: i64,
    ) -> Stored<Decision> {
        let k = &req.origin.key;
        let stream = &endpoint.identity.stream_id;
        let db = self.db;
        let scope = self.scope;
        if let Some(h) = &original.head {
            if !db.prepare("SELECT 1 FROM worker_scheduler_slots
                WHERE scope=? AND target_kind='matter_run' AND target_id=? AND state_revision=? AND state_revision>0")?
                .exists(params![scope,k.run_id,original.slot.state_revision])? {
                return Err(E::SessionOwned)
            }
            if h.active_turn_id.as_ref() != Some(stream)
                || h.engine_kind != Peer
                || original.slot.active_turn_id.as_ref() != Some(stream)
            {
                return Err(E::SessionOwned);
            }
            if h.state == DeliveryHeadState::EffectUnknown {
                return Ok(Decision::Refused {
                    reason: "effect_unknown".into(),
                    head_version: h.version.to_string(),
                    state_revision: original.slot.state_revision.to_string(),
                });
            }
            if h.state != DeliveryHeadState::Running
                || h.pending_approval
                || original.slot.slot_phase != v11::ExecutionSlotPhase::StreamingOrTools
                || original.slot.drain_policy != v11::QueueDrainPolicy::Auto
            {
                return Err(E::SessionOwned);
            }
        } else {
            if db.prepare("SELECT 1 FROM worker_deliveries WHERE scope=?1 AND target_kind='matter_run' AND target_id=?2
                UNION ALL SELECT 1 FROM worker_scheduler_slots WHERE scope=?1 AND target_kind='matter_run' AND target_id=?2")?
                .exists([scope,&k.run_id])? {
                return Err(E::SessionOwned)
            }
            v11::sync_delivery_head(
                db,
                &v11::SyncHeadCmd {
                    scope: scope.into(),
                    target_kind: MatterRun,
                    target_id: k.run_id.clone(),
                    matter_id: Some(k.matter_id.clone()),
                    run_id: Some(k.run_id.clone()),
                    session_id: Some(k.session_id.clone()),
                    state: DeliveryHeadState::Running,
                    engine_kind: Peer,
                    supports_mid_turn_steer: false,
                    active_turn_id: Some(stream.clone()),
                    pending_approval: false,
                    superseded_by_run_id: None,
                    now_ms,
                },
            )
            .map_err(|_| E::Unavailable)?;
        }
        let cmd = v11::EnqueueDeliveryCmd {
            delivery_id: k.operation_id.clone(),
            scope: scope.into(),
            target_kind: MatterRun,
            target_id: k.run_id.clone(),
            matter_id: Some(k.matter_id.clone()),
            run_id: Some(k.run_id.clone()),
            session_id: Some(k.session_id.clone()),
            sender_kind: v11::DeliverySenderKind::User,
            sender_ref: v11::FOLLOWUP_OWNER.into(),
            intent: v11::DeliveryIntent::Followup,
            body_text: req.text.clone(),
            attachments_json,
            engine_kind: Peer,
            supports_mid_turn_steer: false,
            ack_unknown_risk: false,
            interrupt_requested: false,
            write_mode: false,
            claim_owner: String::new(),
            claim_ttl_ms: 0,
            now_ms,
        };
        self.enqueue_member(&cmd)
    }
    pub(super) fn enqueue_member(&self, cmd: &v11::EnqueueDeliveryCmd) -> Stored<Decision> {
        let db = self.db;
        let v11::EnqueueDeliveryOutcome::QueuedForNextTurn { row, head, .. } =
            v11::enqueue_or_resume_delivery(db, cmd).map_err(|_| E::Unavailable)?
        else {
            return Err(E::OperationConflict);
        };
        if row.version != 1
            || row.delivery_id != cmd.delivery_id
            || row.claim_owner.is_some()
            || (cmd.target_kind == MatterRun) != row.linked_event_id.is_some()
            || row.body_text != cmd.body_text
            || row.attachments_json != cmd.attachments_json
        {
            return Err(E::Invalid);
        }
        let rev = v11::read_scheduler_slot(db, self.scope, cmd.target_kind, &cmd.target_id)
            .map_err(|_| E::Unavailable)?
            .state_revision;
        let queued = v11::count_queued_for_target(db, self.scope, cmd.target_kind, &cmd.target_id)
            .map_err(|_| E::Unavailable)?;
        Ok(Decision::QueuedForNextTurn {
            delivery_id: row.delivery_id,
            version: row.version.to_string(),
            seq: row.seq.to_string(),
            head_version: head.version.to_string(),
            state_revision: rev.to_string(),
            queued: queued.try_into().map_err(|_| E::Invalid)?,
        })
    }
}

impl MatterStore {
    pub fn admit_peer_followup<G>(
        &self,
        original: WorkerFollowup,
        req: &MatterFollowup,
        endpoint: &PeerEndpoint,
        decode: impl Fn(&peer_protocol::delivery_receipt::FollowupImage) -> Stored<Vec<u8>>,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<FollowupReceipt> {
        let k = &req.origin.key;
        if !req.valid() || req.text.len() > v11::MAX_DELIVERY_BODY_BYTES {
            return Err(E::Invalid);
        }
        if req.origin.content_sha256
            != peer_protocol::delivery_receipt::followup_digest(&req.text, &req.attachments)
        {
            return Err(E::Invalid);
        }
        // Bound and decode before borrowing the writer. Inline bytes stay in
        // the same immutable request through the INSERT and exact read-back.
        verify_images(&req.attachments, decode)?;
        let home = self
            .path
            .parent()
            .and_then(std::path::Path::parent)
            .ok_or(E::Invalid)?;
        let fp = fingerprint(req)?;
        let images = serde_json::to_string(&req.attachments)?;
        let hold = || {
            Ok((
                pin().ok_or(E::SessionOwned)?,
                endpoint.try_hold_opening(home).ok_or(E::SessionOwned)?,
            ))
        };
        let apply = |tx: &MatterWrite<'_>| -> Stored<FollowupReceipt> {
            if let Some(answer) = tx.followup_answer(k, Some(&fp))? {
                return Ok(answer);
            }
            let source = tx.confirm_receiver(&original, req, endpoint)?;
            let now = chrono::Utc::now().timestamp_millis();
            let decision = tx.enqueue_followup(&original, req, endpoint, images, now)?;
            let answer = FollowupReceipt {
                origin: req.origin.clone(),
                decision,
            };
            if !answer.matches(k) {
                return Err(E::Invalid);
            }
            let evidence = hash(serde_json::to_string(&(&fp, &answer, &source))?.as_bytes());
            let record = json!({"answer":answer,"source":source,"request":fp,"evidence":evidence});
            let inserted = tx.db.execute(
                "INSERT INTO control_operations (scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
                 VALUES(?,?,?,?,?,'committed',?,?,?) ON CONFLICT DO NOTHING",
                params![k.workspace_id,OWNER,k.operation_id,MATTER_FOLLOWUP,fp,k.run_id,record.to_string(),now],
            )?;
            if inserted != 1 {
                return Err(E::OperationConflict);
            }
            Ok(answer)
        };
        self.pinned_command(&k.workspace_id, hold, apply, |_| {})
    }
}

impl MatterQuery<v11::ProjectedSlotSnapshot> {
    /// The current tray has its own read right. Never turn a missing image
    /// into a text-only projection or use a later row to answer an old send.
    pub fn scoped_matter_queue(registration: String, run: String) -> Self {
        Self::new(move |r| {
            let snap = v11::read_projected_slot_snapshot(r.db, r.scope, MatterRun, &run)
                .map_err(|_| E::Unavailable)?;
            let Some(head) = &snap.head else {
                return Err(E::NotFound);
            };
            if !r.db.prepare("SELECT 1 FROM matters WHERE scope=? AND matter_id=? AND owner_bot_id=? AND owner_bot_id=(SELECT bot FROM caller)")?
                .exists(params![r.scope,head.matter_id,registration])? || !r.db.prepare("SELECT 1 FROM worker_scheduler_slots
                WHERE scope=? AND target_kind='matter_run' AND target_id=? AND state_revision=? AND state_revision>0")?
                .exists(params![r.scope,run,snap.slot.state_revision])? {return Err(E::SessionOwned)}
            let changes = crate::matter::v10::queue_control::History::read(r.db,r.scope,MatterRun,&run,&registration)?;
            for row in &snap.items {
                changes.version(row)?;
                let raw:String=r.db.query_row("SELECT receipt_json FROM control_operations WHERE scope=? AND principal=? AND operation_id=? AND method=?",
                    params![r.scope,OWNER,row.delivery_id,MATTER_FOLLOWUP],|v|v.get(0))?;
                let answer: FollowupReceipt =
                    serde_json::from_value(serde_json::from_str::<Value>(&raw)?["answer"].clone())?;
                let key = &answer.origin.key;
                let req = MatterFollowup {
                    origin: answer.origin.clone(),
                    text: row.body_text.clone(),
                    attachments: serde_json::from_str(&row.attachments_json)?,
                };
                if !req.valid()
                    || row.sender_ref != v11::FOLLOWUP_OWNER
                    || row.sender_kind != v11::DeliverySenderKind::User
                    || row.intent != v11::DeliveryIntent::Followup
                    || row.ack_unknown_risk
                    || row.interrupt_requested
                    || row.coalesced_into_id.is_some()
                    || row.body_sha256 != v11::body_sha256_hex(&row.body_text)
                    || key.operation_id != row.delivery_id
                    || key.registration_id != registration
                    || key.run_id != run
                    || Some(&key.matter_id) != row.matter_id.as_ref()
                    || row.matter_id != head.matter_id
                    || Some(&key.session_id) != head.session_id.as_ref()
                    || row.run_id.as_ref() != Some(&run)
                    || !matches!(&answer.decision, Decision::QueuedForNextTurn{seq,..} if *seq==row.seq.to_string())
                    || r.followup_answer(key, Some(&fingerprint(&req)?))?.as_ref() != Some(&answer)
                {
                    return Err(E::Invalid);
                }
                match row.delivery_status {
                    v11::DeliveryStatus::Queued
                        if row.target_epoch == 0
                            && row.claim_owner.is_none() => {}
                    v11::DeliveryStatus::Claimed => {
                        r.check_projected_claim(row, head, &snap.slot, &registration)?
                    }
                    _ => return Err(E::Invalid),
                }
            }
            Ok(snap)
        })
    }
}

pub(super) fn verify_images(
    images: &[peer_protocol::delivery_receipt::FollowupImage],
    decode: impl Fn(&peer_protocol::delivery_receipt::FollowupImage) -> Stored<Vec<u8>>,
) -> Stored<()> {
    for image in images {
        let bytes = decode(image)?;
        if bytes.len() != image.size_bytes as usize || hash(&bytes) != image.sha256 {
            return Err(E::Invalid);
        }
        let format = match image.mime_type.as_str() {
            "image/png" if bytes.ends_with(b"\x00\x00\x00\x00IEND\xaeB`\x82") => {
                image::ImageFormat::Png
            }
            "image/webp"
                if bytes.len() >= 12 && bytes[4..8] == ((bytes.len() - 8) as u32).to_le_bytes() =>
            {
                image::ImageFormat::WebP
            }
            _ => return Err(E::Invalid),
        };
        let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        reader.decode().map_err(|_| E::Invalid)?;
    }
    Ok(())
}
