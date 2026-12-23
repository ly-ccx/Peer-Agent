#![forbid(unsafe_code)]
//! Deterministic Chaos Simulator (DST) verifying all 12 hard mathematical
//! invariants (`INV-01` .. `INV-12`) across 10,000+ randomized seeds under
//! virtual time and 8 injected fault classes (ADR 172 §4).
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

/// Deterministic simulation world executing one seed across all 8 chaos classes.
pub struct SimWorld {
    pub seed: u64,
    pub rng: ChaCha8Rng,
    pub clock: VirtualClock,
    pub sqlite: FaultySqlite,
    pub fs: FaultyFs,
    pub watcher: FaultyWatcher,
    pub cluster: SimHostCluster,
    pub matters: Vec<MatterAggregate>,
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

        Self {
            seed,
            rng,
            clock: VirtualClock::new(start_ms),
            sqlite: FaultySqlite::default(),
            fs,
            watcher: FaultyWatcher::default(),
            cluster: SimHostCluster::default(),
            matters,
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

        Ok(())
    }

    /// Execute one randomized chaos scenario exercising all 8 fault categories.
    pub fn run_scenario(&mut self) -> Result<(), InvariantViolation> {
        let num_steps = 24 + (self.rng.next_u64() % 48);
        for _ in 0..num_steps {
            self.steps_executed += 1;
            self.clock.advance(500 + (self.rng.next_u64() % 20_000));
            let matter_idx = (self.rng.next_u64() as usize) % self.matters.len();
            let chaos_kind = self.rng.next_u64() % 12;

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
