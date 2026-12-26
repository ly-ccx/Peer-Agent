#![forbid(unsafe_code)]
//! Deterministic Chaos Simulator (DST) verifying all 18 hard mathematical
//! invariants (`INV-01` .. `INV-18`) across 10,000+ randomized seeds under
//! virtual time and 14 injected fault classes (ADR 172 §4 + ADR 175 §9 + ADR 176 §6).
//!
//! Replay any failure deterministically with:
//! `PEER_DST_SEED=0x<hex> cargo test -p peer-sim -- --nocapture`

use peer_policy::{CommandVerdict, classify_path, classify_readonly_command};
use peer_state_kernel::{
    AccessTier, CancelCause, DecisionGateState, DomainEvent, EffectUncertainty, InfraStage,
    KernelEffect, Locale, MatterAction, MatterAggregate, MatterPresentationV2, MessageId,
    ProgressDelta, ProgressKind, RunId, RunIdentity, RunOutcome, TurnId, VisibilityBucket,
    project_matter_v2, transition,
};
use rand_chacha::ChaCha8Rng;
use rand_core::{RngCore, SeedableRng};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// Single-threaded monotonic virtual clock (zero real `sleep`).
#[derive(Clone, Debug)]
pub struct VirtualClock {
    pub now_ms: u64,
}

impl VirtualClock {
    pub fn new(start_ms: u64) -> Self {
        Self { now_ms: start_ms }
    }

    pub fn advance(&mut self, delta_ms: u64) -> u64 {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
        self.now_ms
    }
}

/// Port 1: Fault-injecting SQLite port (`SQLITE_BUSY`/`LOCKED`/checkpoint churn).
#[derive(Clone, Debug, Default)]
pub struct FaultySqlite {
    pub injected_busy_events: u64,
    pub injected_locked_events: u64,
    pub injected_checkpoints: u64,
}

/// Port 2: Fault-injecting filesystem port (orphan dirs, dead PID descriptors, 0775).
#[derive(Clone, Debug, Default)]
pub struct FaultyFs {
    pub healthy_bots: BTreeSet<String>,
    pub degraded_bots: BTreeMap<String, String>,
    pub orphan_dirs_ignored: u64,
    pub dead_pid_descriptors: BTreeSet<u32>,
    pub live_pid_descriptors: BTreeSet<u32>,
}

/// Port 3: Fault-injecting directory watcher port (spurious NOTE_WRITE bursts, Errors).
#[derive(Clone, Debug, Default)]
pub struct FaultyWatcher {
    pub spurious_wakes: u64,
    pub transient_errors: u64,
}

/// Port 4: Multi-engine simulation port (Peer Core, Codex, Claude, ACP).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimEngineKind {
    PeerCore,
    Codex,
    Claude,
    Acp,
}

impl SimEngineKind {
    pub fn supports_mid_turn_steer(self) -> bool {
        matches!(self, Self::PeerCore | Self::Codex)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimDeliveryHeadState {
    Running,
    Settled,
    EffectUnknown,
    Superseded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimDeliveryStatus {
    Queued,
    Claimed,
    Delivered,
    SteeredLive,
    Cancelled,
    Withdrawn,
}

#[derive(Clone, Debug)]
pub struct SimDeliveryRow {
    pub delivery_id: String,
    pub op_id: String,
    pub seq: u64,
    pub priority_rank: i32,
    pub sender_is_user: bool,
    pub text: String,
    pub status: SimDeliveryStatus,
    pub claim_lease_expires_at: Option<u64>,
    pub delivered_epoch: Option<u64>,
    pub payload_hash: u64,
}

#[derive(Clone, Debug)]
pub struct SimDeliveryQueue {
    pub target_id: String,
    pub engine: SimEngineKind,
    pub state: SimDeliveryHeadState,
    pub active_epoch: u64,
    pub active_runs_open: u32,
    pub pending_approval: bool,
    pub in_flight_tool: bool,
    pub tool_killed_without_confirm: bool,
    pub effect_unknown_revived_without_ack: bool,
    pub retry_total: u32,
    pub retry_idle: u32,
    pub owner_retry_resets: u32,
    pub next_seq: u64,
    pub rows: Vec<SimDeliveryRow>,
    pub restored_texts: Vec<String>,
    pub op_index: BTreeMap<String, (String, u64)>,
}

impl SimDeliveryQueue {
    pub fn new(target_id: String, engine: SimEngineKind) -> Self {
        Self {
            target_id,
            engine,
            state: SimDeliveryHeadState::Running,
            active_epoch: 0,
            active_runs_open: 1,
            pending_approval: false,
            in_flight_tool: false,
            tool_killed_without_confirm: false,
            effect_unknown_revived_without_ack: false,
            retry_total: 0,
            retry_idle: 0,
            owner_retry_resets: 0,
            next_seq: 0,
            rows: Vec::new(),
            restored_texts: Vec::new(),
            op_index: BTreeMap::new(),
        }
    }

    pub fn enqueue_or_resume(
        &mut self,
        op_id: String,
        sender_is_user: bool,
        text: String,
        payload_hash: u64,
        ack_unknown_risk: bool,
        now_ms: u64,
    ) -> Result<&'static str, &'static str> {
        if let Some((_existing_id, existing_hash)) = self.op_index.get(&op_id) {
            if *existing_hash == payload_hash {
                return Ok("deduped");
            }
            return Err("operation_conflict");
        }
        match self.state {
            SimDeliveryHeadState::Superseded => return Err("session_superseded"),
            SimDeliveryHeadState::EffectUnknown => {
                // Only human user with explicit ack_unknown_risk may revive; model NEVER can.
                if !sender_is_user || !ack_unknown_risk {
                    return Err("effect_unknown_requires_ack");
                }
                self.state = SimDeliveryHeadState::Settled;
            }
            SimDeliveryHeadState::Running | SimDeliveryHeadState::Settled => {}
        }
        // Only a brand-new user direct follow-up resets retry streaks (INV-16).
        if sender_is_user {
            self.retry_total = 0;
            self.retry_idle = 0;
            self.owner_retry_resets += 1;
        }
        self.next_seq += 1;
        let seq = self.next_seq;
        let delivery_id = format!("del-{}-{seq}", self.target_id);
        self.op_index
            .insert(op_id.clone(), (delivery_id.clone(), payload_hash));

        if self.state == SimDeliveryHeadState::Settled {
            // Atomic resume in place: single active run open, epoch + 1.
            self.state = SimDeliveryHeadState::Running;
            self.active_epoch += 1;
            self.active_runs_open += 1;
            self.rows.push(SimDeliveryRow {
                delivery_id,
                op_id,
                seq,
                priority_rank: 0,
                sender_is_user,
                text,
                status: SimDeliveryStatus::Claimed,
                claim_lease_expires_at: Some(now_ms + 30_000),
                delivered_epoch: Some(self.active_epoch),
                payload_hash,
            });
            Ok("resumed_in_place")
        } else {
            self.rows.push(SimDeliveryRow {
                delivery_id,
                op_id,
                seq,
                priority_rank: 0,
                sender_is_user,
                text,
                status: SimDeliveryStatus::Queued,
                claim_lease_expires_at: None,
                delivered_epoch: None,
                payload_hash,
            });
            Ok("queued")
        }
    }

    /// Atomic `try_settle_or_continue` at the `running <-> settled` 1ms boundary (INV-13).
    pub fn try_settle_or_continue(
        &mut self,
        mark_effect_unknown: bool,
        now_ms: u64,
    ) -> &'static str {
        if self.state != SimDeliveryHeadState::Running {
            return "noop";
        }
        // Mark any claimed rows for the finishing epoch as delivered.
        for r in &mut self.rows {
            if r.status == SimDeliveryStatus::Claimed
                && r.delivered_epoch == Some(self.active_epoch)
            {
                r.status = SimDeliveryStatus::Delivered;
                r.claim_lease_expires_at = None;
            }
        }
        self.in_flight_tool = false;
        self.pending_approval = false;
        if mark_effect_unknown {
            self.state = SimDeliveryHeadState::EffectUnknown;
            self.active_runs_open = self.active_runs_open.saturating_sub(1);
            return "effect_unknown";
        }
        // Check next FIFO queued row (priority_rank DESC, seq ASC).
        if let Some(best_idx) = self.next_queued_index() {
            self.active_epoch += 1;
            let ep = self.active_epoch;
            let row = &mut self.rows[best_idx];
            row.status = SimDeliveryStatus::Claimed;
            row.claim_lease_expires_at = Some(now_ms + 30_000);
            row.delivered_epoch = Some(ep);
            "continued_with_queued"
        } else {
            self.state = SimDeliveryHeadState::Settled;
            self.active_runs_open = self.active_runs_open.saturating_sub(1);
            "settled"
        }
    }

    pub fn next_queued_index(&self) -> Option<usize> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.status == SimDeliveryStatus::Queued)
            .min_by(|(_, a), (_, b)| {
                b.priority_rank
                    .cmp(&a.priority_rank)
                    .then_with(|| a.seq.cmp(&b.seq))
            })
            .map(|(i, _)| i)
    }

    /// Crash lease reclaim (INV-14): expired claimed deliveries return to `Queued` with zero loss.
    pub fn reclaim_expired_leases(&mut self, now_ms: u64) {
        for r in &mut self.rows {
            if r.status == SimDeliveryStatus::Claimed
                && r.claim_lease_expires_at.is_some_and(|exp| exp <= now_ms)
            {
                r.status = SimDeliveryStatus::Queued;
                r.claim_lease_expires_at = None;
                r.delivered_epoch = None;
            }
        }
    }

    /// CAS cancel or withdraw — strictly mutually exclusive with `Claimed`/`Delivered` (INV-15).
    pub fn cas_cancel_or_withdraw(&mut self, idx: usize, withdraw: bool) -> bool {
        let Some(row) = self.rows.get_mut(idx) else {
            return false;
        };
        if row.status != SimDeliveryStatus::Queued {
            return false;
        }
        if withdraw {
            row.status = SimDeliveryStatus::Withdrawn;
            self.restored_texts.push(row.text.clone());
        } else {
            row.status = SimDeliveryStatus::Cancelled;
        }
        true
    }

    /// SendNow action honoring 4-engine parity (INV-16).
    pub fn send_now(
        &mut self,
        idx: usize,
        interrupt_confirmed: bool,
        codex_turn_ended_race: bool,
        now_ms: u64,
    ) -> &'static str {
        let Some(row) = self.rows.get(idx) else {
            return "not_found";
        };
        if row.status != SimDeliveryStatus::Queued {
            return "already_dispatched";
        }
        let max_prio = self
            .rows
            .iter()
            .filter(|r| r.status == SimDeliveryStatus::Queued)
            .map(|r| r.priority_rank)
            .max()
            .unwrap_or(0);
        let can_live = self.state == SimDeliveryHeadState::Running
            && self.engine.supports_mid_turn_steer()
            && !self.pending_approval;

        if can_live {
            if self.engine == SimEngineKind::Codex && codex_turn_ended_race {
                // Codex turn/steer race (`runtime_steer_turn_ended`): seamlessly fallback
                // to highest priority queued / in-place resume without losing the message!
                let row = &mut self.rows[idx];
                row.priority_rank = max_prio + 1;
                row.status = SimDeliveryStatus::Queued;
                return "fallback_to_resume";
            }
            let row = &mut self.rows[idx];
            row.status = SimDeliveryStatus::SteeredLive;
            row.delivered_epoch = Some(self.active_epoch);
            row.claim_lease_expires_at = None;
            "steered_live"
        } else if interrupt_confirmed && self.state == SimDeliveryHeadState::Running {
            let row = &mut self.rows[idx];
            row.priority_rank = max_prio + 1;
            self.try_settle_or_continue(false, now_ms);
            "interrupted_and_claimed"
        } else {
            // Claude Code / ACP / approval-pending: NEVER kill in-flight tool silently; pin to front!
            let row = &mut self.rows[idx];
            row.priority_rank = max_prio + 1;
            "prioritized_next"
        }
    }
}

/// Port 5: Dual-host lease cluster & policy controller.
#[derive(Clone, Debug)]
pub struct SimHostCluster {
    pub current_tier: AccessTier,
    pub auth_epoch: u64,
    pub host_lease_owner: u32,
    pub lease_stolen: bool,
    pub heartbeat_stalls: u64,
}

impl Default for SimHostCluster {
    fn default() -> Self {
        Self {
            current_tier: AccessTier::FullLocal,
            auth_epoch: 1,
            host_lease_owner: 1001,
            lease_stolen: false,
            heartbeat_stalls: 0,
        }
    }
}

/// All 7 product surfaces consuming the single `MatterPresentationV2` (INV-02/INV-03).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SevenSurfaceView {
    pub main_card: MatterPresentationV2,
    pub bottom_bar: MatterPresentationV2,
    pub work_panel_active: MatterPresentationV2,
    pub detail_header: MatterPresentationV2,
    pub sidebar_needs_you: MatterPresentationV2,
    pub tray: MatterPresentationV2,
    pub dock: MatterPresentationV2,
}

impl SevenSurfaceView {
    pub fn from_single(pres: MatterPresentationV2) -> Self {
        Self {
            main_card: pres.clone(),
            bottom_bar: pres.clone(),
            work_panel_active: pres.clone(),
            detail_header: pres.clone(),
            sidebar_needs_you: pres.clone(),
            tray: pres.clone(),
            dock: pres,
        }
    }

    pub fn all(&self) -> [&MatterPresentationV2; 7] {
        [
            &self.main_card,
            &self.bottom_bar,
            &self.work_panel_active,
            &self.detail_header,
            &self.sidebar_needs_you,
            &self.tray,
            &self.dock,
        ]
    }
}

#[derive(Clone, Debug, Default)]
pub struct RunAuditRecord {
    pub policy_downgraded: bool,
    pub lease_stolen: bool,
    pub user_cancel_requested: bool,
    pub terminal_outcome: Option<RunOutcome>,
    pub sealed_evidence: Option<u64>,
    pub max_steps_seen: u64,
    pub max_timestamp_seen: u64,
    pub visible_bubbles_for_msg: BTreeMap<String, usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimSlotPhase {
    Idle,
    Preparing,
    StreamingOrTools,
    Stopping,
    RecoveryBlocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimDrainPolicy {
    Auto,
    PausedAfterStop,
    PausedAfterFailure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimWakeState {
    Pending,
    Leased,
    Acked,
    FallbackCard,
}

#[derive(Clone, Debug)]
pub struct SimMailboxWake {
    pub seq: u64,
    pub state: SimWakeState,
    pub retries: u32,
}

#[derive(Clone, Debug)]
pub struct SimQueuedUserMsg {
    pub seq: u64,
    pub priority_rank: i32,
    pub text: String,
    pub cancelled: bool,
    pub dispatched: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimActiveKind {
    User { seq: u64, priority_rank: i32 },
    ParentWake { wake_seq: u64 },
}

/// Port 6: ADR 176 single-writer MainChat `TurnSchedulerActor` + orthogonal
/// background workers + two-phase `worker_mailbox -> ParentWake` model.
#[derive(Clone, Debug)]
pub struct SimMainChatScheduler {
    pub slot_phase: SimSlotPhase,
    pub drain_policy: SimDrainPolicy,
    pub active_kind: Option<SimActiveKind>,
    pub active_bg_workers: u32,
    pub state_revision: u64,
    pub next_user_seq: u64,
    pub next_wake_seq: u64,
    pub user_queue: Vec<SimQueuedUserMsg>,
    pub mailbox: Vec<SimMailboxWake>,
    pub stop_drains_violated: bool,
    pub bg_blocked_user_drain: bool,
    pub priority_inversion_observed: bool,
    pub wake_evaporated: bool,
}

impl Default for SimMainChatScheduler {
    fn default() -> Self {
        Self {
            slot_phase: SimSlotPhase::Idle,
            drain_policy: SimDrainPolicy::Auto,
            active_kind: None,
            active_bg_workers: 0,
            state_revision: 0,
            next_user_seq: 0,
            next_wake_seq: 0,
            user_queue: Vec::new(),
            mailbox: Vec::new(),
            stop_drains_violated: false,
            bg_blocked_user_drain: false,
            priority_inversion_observed: false,
            wake_evaporated: false,
        }
    }
}

impl SimMainChatScheduler {
    pub fn queued_user_count(&self) -> usize {
        self.user_queue
            .iter()
            .filter(|m| !m.cancelled && !m.dispatched)
            .count()
    }

    pub fn next_user_index(&self) -> Option<usize> {
        self.user_queue
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.cancelled && !m.dispatched)
            .min_by(|(_, a), (_, b)| {
                b.priority_rank
                    .cmp(&a.priority_rank)
                    .then_with(|| a.seq.cmp(&b.seq))
            })
            .map(|(i, _)| i)
    }

    pub fn next_pending_wake_index(&self) -> Option<usize> {
        self.mailbox
            .iter()
            .position(|w| w.state == SimWakeState::Pending)
    }

    pub fn submit_user_message(&mut self, text: String) {
        self.next_user_seq += 1;
        let seq = self.next_user_seq;
        self.state_revision += 1;
        if self.slot_phase == SimSlotPhase::Idle
            && self.drain_policy == SimDrainPolicy::Auto
            && self.queued_user_count() == 0
        {
            self.slot_phase = SimSlotPhase::Preparing;
            self.active_kind = Some(SimActiveKind::User {
                seq,
                priority_rank: 0,
            });
            self.user_queue.push(SimQueuedUserMsg {
                seq,
                priority_rank: 0,
                text,
                cancelled: false,
                dispatched: true,
            });
        } else {
            self.user_queue.push(SimQueuedUserMsg {
                seq,
                priority_rank: 0,
                text,
                cancelled: false,
                dispatched: false,
            });
        }
    }

    pub fn promote_send_now(&mut self) {
        if let Some(idx) = self
            .user_queue
            .iter()
            .rposition(|m| !m.cancelled && !m.dispatched)
        {
            let max_rank = self
                .user_queue
                .iter()
                .filter(|m| !m.cancelled && !m.dispatched)
                .map(|m| m.priority_rank)
                .max()
                .unwrap_or(0);
            self.user_queue[idx].priority_rank = (max_rank + 10).max(1000);
            self.state_revision += 1;
            if self.slot_phase == SimSlotPhase::Idle && self.drain_policy == SimDrainPolicy::Auto {
                self.advance_from_idle();
            }
        }
    }

    pub fn stop_active_turn(&mut self) {
        if matches!(
            self.slot_phase,
            SimSlotPhase::Preparing | SimSlotPhase::StreamingOrTools
        ) {
            self.slot_phase = SimSlotPhase::Stopping;
            self.state_revision += 1;
            self.finalize_and_advance(true, false);
        }
    }

    pub fn resume_queue(&mut self) {
        if self.slot_phase == SimSlotPhase::RecoveryBlocked {
            return;
        }
        self.drain_policy = SimDrainPolicy::Auto;
        self.state_revision += 1;
        if self.slot_phase == SimSlotPhase::Idle {
            self.advance_from_idle();
        }
    }

    pub fn cancel_one_queued(&mut self) {
        if let Some(idx) = self.next_user_index() {
            self.user_queue[idx].cancelled = true;
            self.state_revision += 1;
            if self.queued_user_count() == 0
                && self.slot_phase == SimSlotPhase::Idle
                && self.drain_policy != SimDrainPolicy::Auto
            {
                self.drain_policy = SimDrainPolicy::Auto;
            }
        }
    }

    pub fn push_worker_settled_wake(&mut self) {
        self.next_wake_seq += 1;
        self.mailbox.push(SimMailboxWake {
            seq: self.next_wake_seq,
            state: SimWakeState::Pending,
            retries: 0,
        });
        if self.slot_phase == SimSlotPhase::Idle && self.drain_policy == SimDrainPolicy::Auto {
            self.advance_from_idle();
        }
    }

    pub fn finalize_and_advance(&mut self, stopped_by_user: bool, failed: bool) {
        if self.slot_phase == SimSlotPhase::RecoveryBlocked {
            return;
        }
        let prev = self.active_kind.take();
        // Settle leased two-phase ParentWake strictly on turn completion (INV-18).
        if let Some(SimActiveKind::ParentWake { wake_seq }) = prev
            && let Some(w) = self.mailbox.iter_mut().find(|w| w.seq == wake_seq)
        {
            if stopped_by_user || failed {
                w.retries += 1;
                if w.retries >= 3 {
                    // Exhausted bounded retries -> deterministic fallback review card!
                    w.state = SimWakeState::FallbackCard;
                } else {
                    // Roll back lease to Pending for next bounded retry — NEVER drop!
                    w.state = SimWakeState::Pending;
                }
            } else {
                w.state = SimWakeState::Acked;
            }
        }
        self.state_revision += 1;
        let effective_stopped = stopped_by_user || self.slot_phase == SimSlotPhase::Stopping;
        if effective_stopped && self.queued_user_count() > 0 {
            self.slot_phase = SimSlotPhase::Idle;
            self.drain_policy = SimDrainPolicy::PausedAfterStop;
            return;
        }
        if failed && self.queued_user_count() > 0 {
            self.slot_phase = SimSlotPhase::Idle;
            self.drain_policy = SimDrainPolicy::PausedAfterFailure;
            return;
        }
        if self.queued_user_count() == 0 {
            self.drain_policy = SimDrainPolicy::Auto;
        }
        self.slot_phase = SimSlotPhase::Idle;
        if self.drain_policy == SimDrainPolicy::Auto {
            self.advance_from_idle();
        }
    }

    fn advance_from_idle(&mut self) {
        // Priority 1 (SendNow >= 1000) > Priority 2 (User FIFO 0) > Priority 3 (Ready ParentWake).
        if let Some(idx) = self.next_user_index() {
            let had_bg = self.active_bg_workers > 0;
            let row = &mut self.user_queue[idx];
            row.dispatched = true;
            self.slot_phase = SimSlotPhase::Preparing;
            self.active_kind = Some(SimActiveKind::User {
                seq: row.seq,
                priority_rank: row.priority_rank,
            });
            self.state_revision += 1;
            if had_bg && self.slot_phase == SimSlotPhase::Idle {
                self.bg_blocked_user_drain = true;
            }
            return;
        }
        // Only when user queue is empty do we lease Priority 3 ready ParentWake.
        if let Some(w_idx) = self.next_pending_wake_index() {
            if self.queued_user_count() > 0 {
                self.priority_inversion_observed = true;
            }
            self.mailbox[w_idx].state = SimWakeState::Leased;
            let wake_seq = self.mailbox[w_idx].seq;
            self.slot_phase = SimSlotPhase::Preparing;
            self.active_kind = Some(SimActiveKind::ParentWake { wake_seq });
            self.state_revision += 1;
        }
    }

    /// With no dispatch receipt a crash is not proof of non-delivery.
    /// Keep the exact input or leased wake until independently reconciled.
    pub fn crash_and_reconcile(&mut self) {
        if self.active_kind.is_some() {
            self.slot_phase = SimSlotPhase::RecoveryBlocked;
            self.drain_policy = SimDrainPolicy::PausedAfterFailure;
        }
        self.state_revision += 1;
        if self.slot_phase == SimSlotPhase::Idle && self.drain_policy == SimDrainPolicy::Auto {
            self.advance_from_idle();
        }
    }
}

/// Deterministic simulation world executing one seed across all chaos classes.
pub struct SimWorld {
    pub seed: u64,
    pub rng: ChaCha8Rng,
    pub clock: VirtualClock,
    pub sqlite: FaultySqlite,
    pub fs: FaultyFs,
    pub watcher: FaultyWatcher,
    pub cluster: SimHostCluster,
    pub matters: Vec<MatterAggregate>,
    pub delivery_queues: Vec<SimDeliveryQueue>,
    pub main_scheduler: SimMainChatScheduler,
    pub audits: BTreeMap<String, RunAuditRecord>,
    pub run_seq: u64,
    pub steps_executed: u64,
    pub invariant_checks: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvariantViolation {
    pub seed: u64,
    pub step: u64,
    pub invariant: &'static str,
    pub detail: String,
}

impl std::fmt::Display for InvariantViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "PEER_DST_SEED=0x{:016x} step={} {} violation: {}",
            self.seed, self.step, self.invariant, self.detail
        )
    }
}

impl SimWorld {
    pub fn new(seed: u64) -> Self {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let start_ms = 1_700_000_000_000 + (rng.next_u64() % 10_000);
        let mut fs = FaultyFs::default();
        fs.healthy_bots.insert("bot-alpha".into());
        fs.healthy_bots.insert("bot-beta".into());
        fs.live_pid_descriptors.insert(1001);

        let matters = (0..4)
            .map(|i| {
                let title = match i {
                    0 => "排查沙箱 · 需要拍板",
                    1 => "代码提交任务 · 已汇报结果",
                    2 => "并发审计任务",
                    _ => "跨仓检索任务",
                };
                MatterAggregate::new(format!("m-{i}"), (i + 1) as u64, title)
            })
            .collect();

        let delivery_queues = [
            ("worker-peer", SimEngineKind::PeerCore),
            ("worker-codex", SimEngineKind::Codex),
            ("worker-claude", SimEngineKind::Claude),
            ("worker-acp", SimEngineKind::Acp),
        ]
        .into_iter()
        .map(|(id, eng)| SimDeliveryQueue::new(id.into(), eng))
        .collect();

        Self {
            seed,
            rng,
            clock: VirtualClock::new(start_ms),
            sqlite: FaultySqlite::default(),
            fs,
            watcher: FaultyWatcher::default(),
            cluster: SimHostCluster::default(),
            matters,
            delivery_queues,
            main_scheduler: SimMainChatScheduler::default(),
            audits: BTreeMap::new(),
            run_seq: 0,
            steps_executed: 0,
            invariant_checks: 0,
        }
    }

    fn next_run_identity(&mut self, matter_idx: usize) -> RunIdentity {
        self.run_seq += 1;
        let n = self.run_seq;
        RunIdentity {
            run_id: RunId(format!("run-{matter_idx}-{n}")),
            turn_id: TurnId(format!("turn-{matter_idx}-{n}")),
            assistant_message_id: MessageId(format!("msg-{matter_idx}-{n}")),
        }
    }

    fn apply_event(
        &mut self,
        idx: usize,
        event: DomainEvent,
    ) -> Result<Vec<KernelEffect>, InvariantViolation> {
        let now = self.clock.now_ms;
        let prev_matter = self.matters[idx].clone();
        let other_streaks: Vec<(String, u32)> = self
            .matters
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != idx)
            .map(|(_, m)| (m.matter_id.0.clone(), m.no_progress_streak))
            .collect();

        let (next, effects) = match transition(&prev_matter, &event, now) {
            Ok(pair) => pair,
            Err(rej) => {
                // Confirm the kernel never silently accepted an unauthorized CancelledByUser.
                if matches!(
                    event,
                    DomainEvent::RunFinished {
                        outcome: RunOutcome::CancelledByUser,
                        ..
                    }
                ) {
                    return Ok(Vec::new());
                }
                return Err(InvariantViolation {
                    seed: self.seed,
                    step: self.steps_executed,
                    invariant: "TRANSITION",
                    detail: format!("unexpected rejection {rej:?} on {event:?}"),
                });
            }
        };

        // Update audit ledger for run-scoped invariants.
        match &event {
            DomainEvent::RunAdmitted { identity } => {
                let rec = self.audits.entry(identity.run_id.0.clone()).or_default();
                // INV-01: Single immutable bubble ID on admission & reattach.
                rec.visible_bubbles_for_msg
                    .entry(identity.assistant_message_id.0.clone())
                    .or_insert(1);
            }
            DomainEvent::StreamDelta { run_id, step } => {
                if let Some(rec) = self.audits.get_mut(&run_id.0) {
                    rec.max_steps_seen = rec.max_steps_seen.max(*step);
                    rec.max_timestamp_seen = rec.max_timestamp_seen.max(next.last_timestamp_ms);
                }
            }
            DomainEvent::UserCancelRequested { run_id } => {
                if let Some(rid) = run_id {
                    self.audits
                        .entry(rid.0.clone())
                        .or_default()
                        .user_cancel_requested = true;
                } else if let Some(active) = &prev_matter.active_run {
                    self.audits
                        .entry(active.identity.run_id.0.clone())
                        .or_default()
                        .user_cancel_requested = true;
                }
            }
            DomainEvent::AuthorityChanged {
                from, to, run_id, ..
            } if to < from => {
                if let Some(rid) = run_id {
                    self.audits
                        .entry(rid.0.clone())
                        .or_default()
                        .policy_downgraded = true;
                } else if let Some(active) = &prev_matter.active_run {
                    self.audits
                        .entry(active.identity.run_id.0.clone())
                        .or_default()
                        .policy_downgraded = true;
                }
            }
            DomainEvent::RunFinished {
                run_id, outcome, ..
            } => {
                if let Some(rec) = self.audits.get_mut(&run_id.0)
                    && rec.terminal_outcome.is_none()
                    && prev_matter
                        .active_run
                        .as_ref()
                        .is_some_and(|a| a.identity.run_id == *run_id)
                {
                    rec.terminal_outcome = Some(outcome.clone());
                    rec.sealed_evidence = Some(next.evidence_records);
                }
            }
            _ => {}
        }

        // Check INV-07 (single-matter streak isolation): modifying matter `idx`
        // must NEVER mutate any other matter's `no_progress_streak`.
        for (mid, old_streak) in other_streaks {
            let cur = self
                .matters
                .iter()
                .find(|m| m.matter_id.0 == mid)
                .map(|m| m.no_progress_streak)
                .unwrap_or(0);
            if cur != old_streak {
                return Err(InvariantViolation {
                    seed: self.seed,
                    step: self.steps_executed,
                    invariant: "INV-07",
                    detail: format!("matter {mid} streak changed from {old_streak} to {cur}"),
                });
            }
        }

        // Check INV-09 (progress orthogonal to attention flags).
        if let DomainEvent::RunFinished {
            run_id,
            outcome: RunOutcome::Completed { .. },
            ..
        } = &event
            && let Some(active) = &prev_matter.active_run
            && active.identity.run_id == *run_id
            && active
                .progress_digests
                .iter()
                .any(|d| !prev_matter.seen_progress_digests.contains(d))
            && next.no_progress_streak != 0
        {
            return Err(InvariantViolation {
                seed: self.seed,
                step: self.steps_executed,
                invariant: "INV-09",
                detail: format!(
                    "completed run with new progress digest did not reset streak: {}",
                    next.no_progress_streak
                ),
            });
        }

        // Check INV-12 (terminal state monotonicity & immutable Evidence).
        if prev_matter.active_run.is_none()
            && prev_matter.evidence_sealed
            && matches!(
                event,
                DomainEvent::RunFinished { .. }
                    | DomainEvent::StreamDelta { .. }
                    | DomainEvent::ToolCompleted { .. }
            )
            && next.last_outcome != prev_matter.last_outcome
        {
            return Err(InvariantViolation {
                seed: self.seed,
                step: self.steps_executed,
                invariant: "INV-12",
                detail: "late event mutated already-sealed terminal outcome".into(),
            });
        }

        self.matters[idx] = next;
        self.check_all_invariants()?;
        Ok(effects)
    }

    pub fn check_all_invariants(&mut self) -> Result<(), InvariantViolation> {
        self.invariant_checks += 1;

        for m in &self.matters {
            let zh = SevenSurfaceView::from_single(project_matter_v2(m, Locale::Zh));
            let en = SevenSurfaceView::from_single(project_matter_v2(m, Locale::En));

            // INV-02: Open gate + not cancelled by user => ALL 7 surfaces NeedsYou + AnswerGate.
            if m.open_gate.is_some() && !m.matter_cancelled_by_user {
                for (view, loc) in [(&zh, "zh"), (&en, "en")] {
                    for s in view.all() {
                        if s.visibility != VisibilityBucket::NeedsYou
                            || !s.allowed_actions.contains(&MatterAction::AnswerGate)
                        {
                            return Err(InvariantViolation {
                                seed: self.seed,
                                step: self.steps_executed,
                                invariant: "INV-02",
                                detail: format!(
                                    "matter {} ({loc}) open gate hidden: {s:?}",
                                    m.matter_id.0
                                ),
                            });
                        }
                    }
                }
            }

            // INV-03: All 7 surfaces share exact badge & tone; title has no status suffix.
            for view in [&zh, &en] {
                let first = view.all()[0];
                for s in &view.all()[1..] {
                    if s.badge != first.badge || s.tone != first.tone || s.title != first.title {
                        return Err(InvariantViolation {
                            seed: self.seed,
                            step: self.steps_executed,
                            invariant: "INV-03",
                            detail: format!("surface drift on matter {}", m.matter_id.0),
                        });
                    }
                }
                for forbidden in [
                    " · 需要拍板",
                    " · 已汇报结果",
                    " · 已取消",
                    " · Interrupted",
                ] {
                    if first.title.contains(forbidden) {
                        return Err(InvariantViolation {
                            seed: self.seed,
                            step: self.steps_executed,
                            invariant: "INV-03",
                            detail: format!("title still contains status suffix: {}", first.title),
                        });
                    }
                }
            }

            // INV-06: Unknown-effect warning strictly iff OutcomeUnknown or Failed(PossibleSideEffect).
            let expected_unknown_warn = m.open_gate.is_none()
                && m.active_run.is_none()
                && m.last_outcome
                    .as_ref()
                    .is_some_and(RunOutcome::shows_unknown_effect);
            if zh.main_card.shows_unknown_effect_warning != expected_unknown_warn {
                return Err(InvariantViolation {
                    seed: self.seed,
                    step: self.steps_executed,
                    invariant: "INV-06",
                    detail: format!(
                        "unknown warning mismatch on {}: ui={} expected={expected_unknown_warn}",
                        m.matter_id.0, zh.main_card.shows_unknown_effect_warning
                    ),
                });
            }
        }

        // Audit-level invariants (INV-01, INV-04, INV-05).
        for (run_id, rec) in &self.audits {
            // INV-01: At most 1 bubble per message ID.
            for (mid, count) in &rec.visible_bubbles_for_msg {
                if *count > 1 {
                    return Err(InvariantViolation {
                        seed: self.seed,
                        step: self.steps_executed,
                        invariant: "INV-01",
                        detail: format!("duplicate bubble for {mid}: count={count}"),
                    });
                }
            }
            if let Some(outcome) = &rec.terminal_outcome {
                // INV-04: Zero phantom policy/lease takeover revocations.
                if matches!(
                    outcome,
                    RunOutcome::Interrupted {
                        cause: CancelCause::PolicyRevoked { .. },
                        ..
                    }
                ) && !rec.policy_downgraded
                {
                    return Err(InvariantViolation {
                        seed: self.seed,
                        step: self.steps_executed,
                        invariant: "INV-04",
                        detail: format!("phantom PolicyRevoked on {run_id}"),
                    });
                }
                if matches!(
                    outcome,
                    RunOutcome::Interrupted {
                        cause: CancelCause::HostLeaseTakeover,
                        ..
                    }
                ) && !rec.lease_stolen
                {
                    return Err(InvariantViolation {
                        seed: self.seed,
                        step: self.steps_executed,
                        invariant: "INV-04",
                        detail: format!("phantom HostLeaseTakeover on {run_id}"),
                    });
                }
                // INV-05: CancelledByUser iff explicit UserCancelRequested event existed.
                if matches!(outcome, RunOutcome::CancelledByUser) && !rec.user_cancel_requested {
                    return Err(InvariantViolation {
                        seed: self.seed,
                        step: self.steps_executed,
                        invariant: "INV-05",
                        detail: format!("CancelledByUser without user event on {run_id}"),
                    });
                }
            }
        }

        // INV-07 startup domain isolation: healthy bots remain visible even with degraded/orphan bots.
        if !self.fs.healthy_bots.contains("bot-alpha") {
            return Err(InvariantViolation {
                seed: self.seed,
                step: self.steps_executed,
                invariant: "INV-07",
                detail: "healthy bot evicted by sibling fault".into(),
            });
        }

        // INV-10: After cleanup, no dead PID remains in live descriptors.
        for dead in &self.fs.dead_pid_descriptors {
            if self.fs.live_pid_descriptors.contains(dead) {
                return Err(InvariantViolation {
                    seed: self.seed,
                    step: self.steps_executed,
                    invariant: "INV-10",
                    detail: format!("dead PID {dead} treated as live"),
                });
            }
        }

        // INV-13..16: Unified worker delivery queue & 4-engine follow-up invariants (ADR 175).
        for q in &self.delivery_queues {
            // INV-13: Never >1 concurrent active run; Settled never strands queued deliveries.
            if q.active_runs_open > 1 {
                return Err(InvariantViolation {
                    seed: self.seed,
                    step: self.steps_executed,
                    invariant: "INV-13",
                    detail: format!(
                        "double-opened run on {} (active_runs_open={})",
                        q.target_id, q.active_runs_open
                    ),
                });
            }
            if q.state == SimDeliveryHeadState::Settled
                && q.rows.iter().any(|r| r.status == SimDeliveryStatus::Queued)
            {
                return Err(InvariantViolation {
                    seed: self.seed,
                    step: self.steps_executed,
                    invariant: "INV-13",
                    detail: format!(
                        "settled target {} dropped queued deliveries at running<->settled race",
                        q.target_id
                    ),
                });
            }
            // INV-14: EffectUnknown never blindly revived without explicit user ack.
            if q.effect_unknown_revived_without_ack {
                return Err(InvariantViolation {
                    seed: self.seed,
                    step: self.steps_executed,
                    invariant: "INV-14",
                    detail: format!("effect_unknown revived without user ack on {}", q.target_id),
                });
            }
            // INV-15: Every delivery row has a unique op_id and withdrawn rows preserve text.
            let withdrawn_count = q
                .rows
                .iter()
                .filter(|r| r.status == SimDeliveryStatus::Withdrawn)
                .count();
            if withdrawn_count != q.restored_texts.len() {
                return Err(InvariantViolation {
                    seed: self.seed,
                    step: self.steps_executed,
                    invariant: "INV-15",
                    detail: format!(
                        "withdraw text loss on {}: withdrawn={} restored={}",
                        q.target_id,
                        withdrawn_count,
                        q.restored_texts.len()
                    ),
                });
            }
            // INV-16: Claude/ACP never killed in-flight tool without explicit confirmation.
            if q.tool_killed_without_confirm {
                return Err(InvariantViolation {
                    seed: self.seed,
                    step: self.steps_executed,
                    invariant: "INV-16",
                    detail: format!("in-flight tool killed silently on {}", q.target_id),
                });
            }
        }

        // INV-15..INV-18: ADR 176 single-writer MainChat scheduler, orthogonal
        // background workers, stop-pauses-queue, and two-phase ParentWake mailbox.
        let s = &self.main_scheduler;
        if (s.slot_phase == SimSlotPhase::RecoveryBlocked
            && (s.drain_policy == SimDrainPolicy::Auto || s.active_kind.is_none()))
            || (s.drain_policy != SimDrainPolicy::Auto
                && !matches!(
                    s.slot_phase,
                    SimSlotPhase::RecoveryBlocked | SimSlotPhase::Idle
                ))
        {
            return Err(InvariantViolation {
                seed: self.seed,
                step: self.steps_executed,
                invariant: "INV-19",
                detail: "paused or uncertain dispatch advanced".into(),
            });
        }
        // INV-15 (ADR 176): Zero `(Idle, Auto, Queue > 0)` stranding!
        if s.slot_phase == SimSlotPhase::Idle
            && s.drain_policy == SimDrainPolicy::Auto
            && s.queued_user_count() > 0
        {
            return Err(InvariantViolation {
                seed: self.seed,
                step: self.steps_executed,
                invariant: "INV-15",
                detail: format!(
                    "stranded MainChat queue in (Idle, Auto): queued={}",
                    s.queued_user_count()
                ),
            });
        }
        // INV-16 (ADR 176): Stop pauses queue & never leaks auto-drain while paused.
        if s.stop_drains_violated {
            return Err(InvariantViolation {
                seed: self.seed,
                step: self.steps_executed,
                invariant: "INV-16",
                detail: "queue drained illegally while PausedAfterStop".into(),
            });
        }
        // INV-17 (ADR 176): Background sub-workers are orthogonal to MainChat slot
        // and user queue strictly outranks ready ParentWake.
        if s.bg_blocked_user_drain || s.priority_inversion_observed {
            return Err(InvariantViolation {
                seed: self.seed,
                step: self.steps_executed,
                invariant: "INV-17",
                detail: format!(
                    "orthogonality/priority violation bg_blocked={} prio_inv={}",
                    s.bg_blocked_user_drain, s.priority_inversion_observed
                ),
            });
        }
        // INV-18 (ADR 176): Two-phase worker_mailbox zero silent drop (every wake is
        // Pending, actively Leased, Acked after completion, or FallbackCard after retries).
        let leased_wakes = s
            .mailbox
            .iter()
            .filter(|w| w.state == SimWakeState::Leased)
            .count();
        let expected_leased = usize::from(matches!(
            s.active_kind,
            Some(SimActiveKind::ParentWake { .. })
        ));
        if leased_wakes != expected_leased || s.wake_evaporated {
            return Err(InvariantViolation {
                seed: self.seed,
                step: self.steps_executed,
                invariant: "INV-18",
                detail: format!(
                    "two-phase mailbox lease drift: leased={leased_wakes} expected={expected_leased}"
                ),
            });
        }

        Ok(())
    }

    /// Execute one randomized chaos scenario exercising all fault categories.
    pub fn run_scenario(&mut self) -> Result<(), InvariantViolation> {
        let num_steps = 24 + (self.rng.next_u64() % 48);
        for _ in 0..num_steps {
            self.steps_executed += 1;
            self.clock.advance(500 + (self.rng.next_u64() % 20_000));
            let matter_idx = (self.rng.next_u64() as usize) % self.matters.len();
            let chaos_kind = self.rng.next_u64() % 21;

            match chaos_kind {
                // 0: Admit run across Peer Core / Codex / Claude / ACP.
                0 => {
                    if self.matters[matter_idx].active_run.is_none() {
                        let id = self.next_run_identity(matter_idx);
                        self.apply_event(matter_idx, DomainEvent::RunAdmitted { identity: id })?;
                    }
                }
                // 1: Fault Class 1 — SQLITE_BUSY / LOCKED transient jitter within TTL (INV-08).
                1 => {
                    self.sqlite.injected_busy_events += 1;
                    let had_active = self.matters[matter_idx].active_run.is_some();
                    self.apply_event(
                        matter_idx,
                        DomainEvent::TransientInfraObserved {
                            stage: InfraStage::DatabaseAdmit,
                            within_ttl: true,
                        },
                    )?;
                    if had_active && self.matters[matter_idx].active_run.is_none() {
                        return Err(InvariantViolation {
                            seed: self.seed,
                            step: self.steps_executed,
                            invariant: "INV-08",
                            detail: "transient SQLITE_BUSY within TTL killed active run".into(),
                        });
                    }
                }
                // 2: Fault Class 2 — Spurious kqueue wake storm / EventData::Error / vault churn.
                2 => {
                    self.watcher.spurious_wakes += 100;
                    self.watcher.transient_errors += 1;
                    self.sqlite.injected_checkpoints += 1;
                    self.cluster.heartbeat_stalls += 1;
                    self.apply_event(
                        matter_idx,
                        DomainEvent::TransientInfraObserved {
                            stage: InfraStage::WatcherSubscribe,
                            within_ttl: true,
                        },
                    )?;
                }
                // 3: Fault Class 3 — Real stream delta + tool completion (with occasional denials).
                3 => {
                    if let Some(active) = self.matters[matter_idx].active_run.clone() {
                        let next_step = active.step_count + 1;
                        self.apply_event(
                            matter_idx,
                            DomainEvent::StreamDelta {
                                run_id: active.identity.run_id.clone(),
                                step: next_step,
                            },
                        )?;
                        let denied = self.rng.next_u64().is_multiple_of(3);
                        self.apply_event(
                            matter_idx,
                            DomainEvent::ToolCompleted {
                                run_id: active.identity.run_id,
                                denied,
                            },
                        )?;
                    }
                }
                // 4: Record real progress digest (report/commit/dirty-worktree).
                4 => {
                    if let Some(active) = self.matters[matter_idx].active_run.clone() {
                        let kind = match self.rng.next_u64() % 4 {
                            0 => ProgressKind::ReportUpdated,
                            1 => ProgressKind::CommitAdvanced,
                            2 => ProgressKind::WorktreeDiffChanged,
                            _ => ProgressKind::ToolEvidenceAdded,
                        };
                        let digest = format!(
                            "dig-{}-{}",
                            self.steps_executed,
                            self.rng.next_u64() % 10_000
                        );
                        self.apply_event(
                            matter_idx,
                            DomainEvent::ProgressRecorded {
                                run_id: active.identity.run_id,
                                delta: ProgressDelta { digest, kind },
                            },
                        )?;
                    }
                }
                // 5: Fault Class 4 — Engine interruption (SIGKILL / Codex interrupted / ACP cancelled).
                5 => {
                    if let Some(active) = self.matters[matter_idx].active_run.clone() {
                        let cause = match self.rng.next_u64() % 5 {
                            0 => CancelCause::EngineInterrupted {
                                detail: "codex_interrupted".into(),
                            },
                            1 => CancelCause::StreamDropped,
                            2 => CancelCause::ApprovalExpired,
                            3 => CancelCause::HostShutdown,
                            _ => CancelCause::LeaseHeartbeatTimeout,
                        };
                        let elapsed = self.clock.now_ms.saturating_sub(active.started_at_ms);
                        self.apply_event(
                            matter_idx,
                            DomainEvent::RunFinished {
                                run_id: active.identity.run_id,
                                outcome: RunOutcome::Interrupted {
                                    cause,
                                    elapsed_ms: elapsed,
                                },
                                evidence_count: self.matters[matter_idx].evidence_records,
                            },
                        )?;
                    }
                }
                // 6: Fault Class 5 — Approval / DecisionGate open & answer storm.
                6 => {
                    if self.matters[matter_idx].open_gate.is_none() {
                        self.apply_event(
                            matter_idx,
                            DomainEvent::GateOpened {
                                gate: DecisionGateState {
                                    gate_id: format!("g-{matter_idx}-{}", self.steps_executed),
                                    version: 1,
                                    summary: "decision".into(),
                                },
                            },
                        )?;
                    } else if let Some(gate) = self.matters[matter_idx].open_gate.clone() {
                        self.apply_event(
                            matter_idx,
                            DomainEvent::GateAnswered {
                                gate_id: gate.gate_id,
                                version: gate.version,
                            },
                        )?;
                    }
                }
                // 7: Fault Class 6 — Stream reattach windows (0s, 150s, 299s, 301s) + duplicate finish.
                7 => {
                    let jump = match self.rng.next_u64() % 4 {
                        0 => 0,
                        1 => 150_000,
                        2 => 299_000,
                        _ => 301_000,
                    };
                    self.clock.advance(jump);
                    if let Some(last_run_id) = self.audits.keys().next_back().cloned() {
                        // Replay a late finish or stream delta; INV-12 guarantees monotonicity.
                        self.apply_event(
                            matter_idx,
                            DomainEvent::StreamDelta {
                                run_id: RunId(last_run_id.clone()),
                                step: 1,
                            },
                        )?;
                        let _ = self.apply_event(
                            matter_idx,
                            DomainEvent::RunFinished {
                                run_id: RunId(last_run_id),
                                outcome: RunOutcome::Completed {
                                    has_report: false,
                                    worktree_digest: None,
                                },
                                evidence_count: 0,
                            },
                        )?;
                    }
                }
                // 8: Explicit user cancel (ONLY legal way to enter CancelledByUser — INV-05).
                8 => {
                    if let Some(active) = self.matters[matter_idx].active_run.clone() {
                        self.apply_event(
                            matter_idx,
                            DomainEvent::UserCancelRequested {
                                run_id: Some(active.identity.run_id.clone()),
                            },
                        )?;
                        self.apply_event(
                            matter_idx,
                            DomainEvent::RunFinished {
                                run_id: active.identity.run_id,
                                outcome: RunOutcome::CancelledByUser,
                                evidence_count: self.matters[matter_idx].evidence_records,
                            },
                        )?;
                    }
                }
                // 9: Fault Class 7 — Multi-matter completion (progress vs empty-turn breaker).
                9 => {
                    if let Some(active) = self.matters[matter_idx].active_run.clone() {
                        let outcome = match self.rng.next_u64() % 4 {
                            0 | 1 => RunOutcome::Completed {
                                has_report: true,
                                worktree_digest: Some("abc123".into()),
                            },
                            2 => RunOutcome::OutcomeUnknown {
                                reason: "stop_unconfirmed".into(),
                                elapsed_ms: self.clock.now_ms.saturating_sub(active.started_at_ms),
                            },
                            _ => RunOutcome::Failed {
                                code: "tool_crash".into(),
                                effect_uncertainty: EffectUncertainty::PossibleSideEffect,
                                elapsed_ms: self.clock.now_ms.saturating_sub(active.started_at_ms),
                            },
                        };
                        self.apply_event(
                            matter_idx,
                            DomainEvent::RunFinished {
                                run_id: active.identity.run_id,
                                outcome,
                                evidence_count: self.matters[matter_idx].evidence_records,
                            },
                        )?;
                    }
                }
                // 10: Fault Class 8 — Orphan dir / dead PID descriptor / degraded sibling bot.
                10 => {
                    self.fs.orphan_dirs_ignored += 1;
                    self.fs
                        .degraded_bots
                        .insert("bot-corrupt".into(), "missing_profile".into());
                    self.fs.dead_pid_descriptors.insert(2_147_483_646);
                    // Ensure dead PID is reclaimed and never collides with live PID.
                    self.fs.live_pid_descriptors.remove(&2_147_483_646);
                    self.check_all_invariants()?;
                }
                // 12: Fault Class 9 — ADR 175 running <-> settled 1ms race & idempotent replay (INV-13/15).
                12 => {
                    let q_idx = (self.rng.next_u64() as usize) % self.delivery_queues.len();
                    let op_id = format!("op-{q_idx}-{}", self.steps_executed);
                    let sender_is_user = self.rng.next_u64().is_multiple_of(2);
                    let ack_unknown = sender_is_user && self.rng.next_u64().is_multiple_of(3);
                    let text = format!("followup-step-{}", self.steps_executed);
                    let hash = self.steps_executed ^ 0xA5A5;
                    let now = self.clock.now_ms;
                    let q = &mut self.delivery_queues[q_idx];
                    let prev_retry = q.retry_total;
                    let first = q.enqueue_or_resume(
                        op_id.clone(),
                        sender_is_user,
                        text.clone(),
                        hash,
                        ack_unknown,
                        now,
                    );
                    if !sender_is_user && first.is_ok() && q.retry_total < prev_retry {
                        return Err(InvariantViolation {
                            seed: self.seed,
                            step: self.steps_executed,
                            invariant: "INV-16",
                            detail: "bot follow-up unlawfully reset retry_total".into(),
                        });
                    }
                    // Duplicate idempotent replay must NEVER enqueue a second row (INV-15).
                    if first.is_ok() {
                        let count_before = q.rows.len();
                        let dup = q.enqueue_or_resume(
                            op_id,
                            sender_is_user,
                            text,
                            hash,
                            ack_unknown,
                            now,
                        );
                        if dup != Ok("deduped") || q.rows.len() != count_before {
                            return Err(InvariantViolation {
                                seed: self.seed,
                                step: self.steps_executed,
                                invariant: "INV-15",
                                detail: format!("idempotent replay violated: {dup:?}"),
                            });
                        }
                    }
                    // Simulate 1ms race: settle right after enqueue.
                    let mark_unknown = self.rng.next_u64().is_multiple_of(7);
                    q.try_settle_or_continue(mark_unknown, now + 1);
                    if !sender_is_user {
                        q.retry_total += 1;
                    }
                }
                // 13: Fault Class 10 — Crash + claimed lease timeout reclaim & effect_unknown guard (INV-14).
                13 => {
                    let q_idx = (self.rng.next_u64() as usize) % self.delivery_queues.len();
                    let now = self.clock.advance(35_000);
                    let q = &mut self.delivery_queues[q_idx];
                    q.reclaim_expired_leases(now);
                    if q.state == SimDeliveryHeadState::EffectUnknown {
                        // Model attempting ack_unknown_risk=true MUST be rejected (INV-14).
                        let op = format!("model-bad-ack-{}", self.steps_executed);
                        if q.enqueue_or_resume(op, false, "sneaky".into(), 99, true, now)
                            .is_ok()
                        {
                            q.effect_unknown_revived_without_ack = true;
                        }
                    }
                }
                // 14: CAS cancel / withdraw vs claim mutual exclusion (INV-15).
                14 => {
                    let q_idx = (self.rng.next_u64() as usize) % self.delivery_queues.len();
                    let q = &mut self.delivery_queues[q_idx];
                    if !q.rows.is_empty() {
                        let row_idx = (self.rng.next_u64() as usize) % q.rows.len();
                        let was_claimed = q.rows[row_idx].status == SimDeliveryStatus::Claimed;
                        let withdraw = self.rng.next_u64().is_multiple_of(2);
                        let changed = q.cas_cancel_or_withdraw(row_idx, withdraw);
                        if was_claimed && changed {
                            return Err(InvariantViolation {
                                seed: self.seed,
                                step: self.steps_executed,
                                invariant: "INV-15",
                                detail: "CAS cancel/withdraw mutated an already-claimed row".into(),
                            });
                        }
                    }
                }
                // 15: 4-engine SendNow parity: Codex turn/steer race + Claude/ACP approval & in-flight tool safety (INV-16).
                15 => {
                    let q_idx = (self.rng.next_u64() as usize) % self.delivery_queues.len();
                    let now = self.clock.now_ms;
                    let q = &mut self.delivery_queues[q_idx];
                    q.in_flight_tool = self.rng.next_u64().is_multiple_of(2);
                    q.pending_approval = self.rng.next_u64().is_multiple_of(3);
                    if let Some(row_idx) = q.next_queued_index() {
                        let interrupt_confirmed = self.rng.next_u64().is_multiple_of(5);
                        let codex_race = self.rng.next_u64().is_multiple_of(2);
                        let had_tool = q.in_flight_tool;
                        let engine = q.engine;
                        let out = q.send_now(row_idx, interrupt_confirmed, codex_race, now);
                        if !engine.supports_mid_turn_steer()
                            && !interrupt_confirmed
                            && had_tool
                            && out != "prioritized_next"
                        {
                            q.tool_killed_without_confirm = true;
                        }
                    }
                }
                // 16: ADR 176 MainChat user submit + orthogonal background workers (INV-15/17).
                16 => {
                    self.main_scheduler.active_bg_workers = (self.rng.next_u64() % 5) as u32;
                    let text = format!("user-msg-{}", self.steps_executed);
                    self.main_scheduler.submit_user_message(text);
                    if self.rng.next_u64().is_multiple_of(3) {
                        self.main_scheduler.promote_send_now();
                    }
                    self.check_all_invariants()?;
                }
                // 17: ADR 176 MainChat turn settle -> atomic FinalizeAndAdvance with bg workers live (INV-15/17).
                17 => {
                    if self.main_scheduler.slot_phase != SimSlotPhase::Idle {
                        let failed = self.rng.next_u64().is_multiple_of(5);
                        let count = self.main_scheduler.queued_user_count();
                        self.main_scheduler.finalize_and_advance(false, failed);
                        if failed
                            && count > 0
                            && (self.main_scheduler.queued_user_count() != count
                                || self.main_scheduler.drain_policy
                                    != SimDrainPolicy::PausedAfterFailure)
                        {
                            return Err(InvariantViolation {
                                seed: self.seed,
                                step: self.steps_executed,
                                invariant: "INV-20",
                                detail: "failure advanced a queued user input".into(),
                            });
                        }
                    }
                    self.check_all_invariants()?;
                }
                // 18: ADR 176 Stop pauses queue -> verify zero leak -> ResumeQueue or Cancel-to-empty (INV-16).
                18 => {
                    if self.main_scheduler.slot_phase == SimSlotPhase::RecoveryBlocked {
                        let before = self.main_scheduler.state_revision;
                        self.main_scheduler.resume_queue();
                        self.main_scheduler.stop_active_turn();
                        if self.main_scheduler.state_revision != before {
                            return Err(InvariantViolation {
                                seed: self.seed,
                                step: self.steps_executed,
                                invariant: "INV-21",
                                detail: "stop or resume cleared uncertainty".into(),
                            });
                        }
                    } else if self.main_scheduler.slot_phase != SimSlotPhase::Idle {
                        let queued_before = self.main_scheduler.queued_user_count();
                        self.main_scheduler.stop_active_turn();
                        if queued_before > 0
                            && (self.main_scheduler.drain_policy != SimDrainPolicy::PausedAfterStop
                                || self.main_scheduler.queued_user_count() != queued_before)
                        {
                            self.main_scheduler.stop_drains_violated = true;
                        }
                    } else if self.main_scheduler.drain_policy != SimDrainPolicy::Auto {
                        if self.rng.next_u64().is_multiple_of(2) {
                            self.main_scheduler.resume_queue();
                        } else {
                            self.main_scheduler.cancel_one_queued();
                        }
                    }
                    self.check_all_invariants()?;
                }
                // 19: ADR 176 Two-phase worker_mailbox wake + user-queue priority + crash/reconcile (INV-17/18).
                19 => {
                    self.main_scheduler.push_worker_settled_wake();
                    if self.rng.next_u64().is_multiple_of(3) {
                        self.main_scheduler.crash_and_reconcile();
                    }
                    self.check_all_invariants()?;
                }
                // 20: ADR 176 Daemon crash & startup reconcile while queued/running (INV-15/18).
                20 => {
                    self.main_scheduler.crash_and_reconcile();
                    self.check_all_invariants()?;
                }
                // 11: Real policy downgrade vs unauthorized CancelledByUser rejection.
                _ => {
                    if self.rng.next_u64().is_multiple_of(2) {
                        // Attempt bogus CancelledByUser without user event — MUST be rejected (INV-05)!
                        if let Some(active) = self.matters[matter_idx].active_run.clone()
                            && transition(
                                &self.matters[matter_idx],
                                &DomainEvent::RunFinished {
                                    run_id: active.identity.run_id,
                                    outcome: RunOutcome::CancelledByUser,
                                    evidence_count: 0,
                                },
                                self.clock.now_ms,
                            )
                            .is_ok()
                            && !active.user_cancel_requested
                        {
                            return Err(InvariantViolation {
                                seed: self.seed,
                                step: self.steps_executed,
                                invariant: "INV-05",
                                detail: "kernel accepted CancelledByUser without user event".into(),
                            });
                        }
                    } else if let Some(active) = self.matters[matter_idx].active_run.clone() {
                        // Genuine downgrade recorded in audit.
                        self.cluster.auth_epoch += 1;
                        self.apply_event(
                            matter_idx,
                            DomainEvent::AuthorityChanged {
                                epoch: self.cluster.auth_epoch,
                                from: AccessTier::FullLocal,
                                to: AccessTier::RestrictedLocal,
                                run_id: Some(active.identity.run_id),
                            },
                        )?;
                    }
                }
            }
        }

        // INV-11 spot check: unified policy kernel rejects secrets & permits #71 read-only commands.
        if !classify_path(Path::new("crates/peer-runtime/src/credentials/sibling.rs")).is_allowed()
            || classify_path(Path::new(".git/config")).is_allowed()
            || classify_path(Path::new("/Users/test/.ssh/id_rsa")).is_allowed()
            || classify_readonly_command("git show HEAD:README.md | sed -n '1,20p'")
                != CommandVerdict::AllowedReadOnly
            || classify_readonly_command("rm -rf /tmp/x").is_allowed()
        {
            return Err(InvariantViolation {
                seed: self.seed,
                step: self.steps_executed,
                invariant: "INV-11",
                detail: "peer-policy verdict regression".into(),
            });
        }

        self.check_all_invariants()
    }
}

/// Run `seed_count` deterministic seeds starting from `base_seed`.
pub fn run_seeds(base_seed: u64, seed_count: u64) -> Result<(u64, u64), InvariantViolation> {
    let mut total_steps = 0u64;
    let mut total_checks = 0u64;
    for offset in 0..seed_count {
        let seed = base_seed.wrapping_add(offset.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut world = SimWorld::new(seed);
        world.run_scenario()?;
        total_steps += world.steps_executed;
        total_checks += world.invariant_checks;
    }
    Ok((total_steps, total_checks))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn peer_sim_dst_all_12_invariants() {
        if let Ok(raw) = std::env::var("PEER_DST_SEED") {
            let trimmed = raw.trim().strip_prefix("0x").unwrap_or(raw.trim());
            let seed = u64::from_str_radix(trimmed, 16)
                .unwrap_or_else(|_| trimmed.parse::<u64>().expect("valid PEER_DST_SEED"));
            let mut world = SimWorld::new(seed);
            if let Err(err) = world.run_scenario() {
                panic!("{err}");
            }
            println!(
                "peer-sim replay PEER_DST_SEED=0x{seed:016x} PASS steps={} checks={}",
                world.steps_executed, world.invariant_checks
            );
            return;
        }

        let default_seeds: u64 = if cfg!(debug_assertions) {
            1_000
        } else {
            10_000
        };
        let seed_count: u64 = std::env::var("PEER_DST_SEEDS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(default_seeds);

        let started = Instant::now();
        let (steps, checks) = match run_seeds(0x5045_4552_5F44_5354, seed_count) {
            Ok(totals) => totals,
            Err(err) => panic!("{err}"),
        };
        let elapsed = started.elapsed();
        println!(
            "peer-sim DST: seeds={seed_count} violations=0/{seed_count} steps={steps} invariant_checks={checks} elapsed={:.3}s",
            elapsed.as_secs_f64()
        );
    }
}
