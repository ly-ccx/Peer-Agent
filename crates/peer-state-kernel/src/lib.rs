#![forbid(unsafe_code)]
//! Single pure-function state kernel for Matters, Runs, Error Quadrants,
//! and unified presentation projection across all 7 UI surfaces (ADR 172).
//!
//! Zero I/O, zero `tokio`, zero SQLite — fully deterministic and directly
//! drivable by `crates/peer-sim` under virtual time and fault injection.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub mod worker_title;
pub use worker_title::{
    WorkerTitleInput, clean_worker_title_candidate, derive_worker_title, format_engine_label,
    is_generic_worker_label,
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RunId(pub String);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TurnId(pub String);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MessageId(pub String);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MatterId(pub String);

/// Immutable identity allocated in a single transaction before any stream or
/// child process starts (ADR 172 §3.1). Eliminates `"worker-<uuid>"` vs
/// `"external-worker-<attempt_id>"` dual-bubble drift.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunIdentity {
    pub run_id: RunId,
    pub turn_id: TurnId,
    pub assistant_message_id: MessageId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AccessTier {
    RestrictedLocal,
    AskBeforeLocal,
    SessionLocal,
    FullLocal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InfraStage {
    DatabaseAdmit,
    DatabaseCommit,
    PolicyRead,
    HostLease,
    WatcherSubscribe,
    StreamDropped,
    TransportIo,
}

/// Exhaustive taxonomy of non-user execution interruptions (ADR 172 §1.1).
/// `UserRequested` is deliberately absent so `CancelledByUser` and
/// `Interrupted` can never represent contradictory states.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CancelCause {
    PolicyRevoked { from: AccessTier, to: AccessTier },
    HostLeaseTakeover,
    LeaseHeartbeatTimeout,
    InfraUnavailable { stage: InfraStage },
    EngineInterrupted { detail: String },
    ApprovalExpired,
    HostShutdown,
    HandoffSuperseded { successor_run_id: RunId },
    StreamDropped,
    SafetyBreaker,
}

impl CancelCause {
    pub fn code(&self) -> &'static str {
        match self {
            Self::PolicyRevoked { .. } => "policy_revoked",
            Self::HostLeaseTakeover => "host_lease_takeover",
            Self::LeaseHeartbeatTimeout => "lease_heartbeat_timeout",
            Self::InfraUnavailable { .. } => "infra_unavailable",
            Self::EngineInterrupted { .. } => "engine_interrupted",
            Self::ApprovalExpired => "approval_expired",
            Self::HostShutdown => "host_shutdown",
            Self::HandoffSuperseded { .. } => "host_handoff_replaced",
            Self::StreamDropped => "stream_dropped",
            Self::SafetyBreaker => "safety_breaker",
        }
    }

    pub fn label(&self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::PolicyRevoked { .. }, Locale::Zh) => "权限已变更",
            (Self::PolicyRevoked { .. }, Locale::En) => "Policy revoked",
            (Self::HostLeaseTakeover, Locale::Zh) => "宿主已接管",
            (Self::HostLeaseTakeover, Locale::En) => "Host lease taken over",
            (Self::LeaseHeartbeatTimeout, Locale::Zh) => "租约心跳超时",
            (Self::LeaseHeartbeatTimeout, Locale::En) => "Lease heartbeat timed out",
            (Self::InfraUnavailable { .. }, Locale::Zh) => "本地服务暂不可用",
            (Self::InfraUnavailable { .. }, Locale::En) => "Local infrastructure unavailable",
            (Self::EngineInterrupted { .. }, Locale::Zh) => "引擎中断",
            (Self::EngineInterrupted { .. }, Locale::En) => "Engine interrupted",
            (Self::ApprovalExpired, Locale::Zh) => "审批已过期",
            (Self::ApprovalExpired, Locale::En) => "Approval expired",
            (Self::HostShutdown, Locale::Zh) => "宿主正在退出",
            (Self::HostShutdown, Locale::En) => "Host shutting down",
            (Self::HandoffSuperseded { .. }, Locale::Zh) => "已交接新执行",
            (Self::HandoffSuperseded { .. }, Locale::En) => "Superseded by handoff",
            (Self::StreamDropped, Locale::Zh) => "输出流已断开",
            (Self::StreamDropped, Locale::En) => "Output stream dropped",
            (Self::SafetyBreaker, Locale::Zh) => "安全熔断暂停",
            (Self::SafetyBreaker, Locale::En) => "Paused by safety breaker",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectUncertainty {
    None,
    PossibleSideEffect,
}

/// Only terminal outcome enum allowed across the entire runtime (ADR 172 §1.1).
/// `CancelledByUser` may ONLY be produced by `DomainEvent::UserCancelRequested`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunOutcome {
    Completed {
        has_report: bool,
        worktree_digest: Option<String>,
    },
    Failed {
        code: String,
        effect_uncertainty: EffectUncertainty,
        elapsed_ms: u64,
    },
    CancelledByUser,
    Interrupted {
        cause: CancelCause,
        elapsed_ms: u64,
    },
    OutcomeUnknown {
        reason: String,
        elapsed_ms: u64,
    },
}

impl RunOutcome {
    pub fn shows_unknown_effect(&self) -> bool {
        matches!(
            self,
            Self::OutcomeUnknown { .. }
                | Self::Failed {
                    effect_uncertainty: EffectUncertainty::PossibleSideEffect,
                    ..
                }
        )
    }
}

/// Three-state authority / lease / policy check verdict (ADR 172 §2.2).
/// Never collapse `Transient` into `Violated` or `CancelledByUser`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome<T, R, E> {
    Valid(T),
    Violated(R),
    Transient(E),
}

impl<T, R, E> CheckOutcome<T, R, E> {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid(_))
    }

    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Transient(_))
    }

    pub fn is_violated(&self) -> bool {
        matches!(self, Self::Violated(_))
    }
}

/// Four-quadrant error classification (ADR 172 §2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorQuadrant {
    SecurityViolation,
    TransientInfraError,
    UserAction,
    Stagnation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Locale {
    Zh,
    En,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VisibilityBucket {
    Active,
    NeedsYou,
    Archived,
    Queued,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MatterPrimaryState {
    Pending,
    Running,
    NeedsUser,
    EffectUnknown,
    Completed,
    Interrupted,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SemanticTone {
    Neutral,
    Active,
    Success,
    Warn,
    Danger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MatterAction {
    AnswerGate,
    ReconcileUnknown,
    Rerun,
    Stop,
    OpenDetail,
    Close,
    OpenPermissions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AttentionFlag {
    PartialExecutionWithDenials,
    ControlDegraded,
    TransientInfraRetrying,
    PermissionDenied,
    ZeroCommitDirtyWorktree,
}

/// Orthogonal progress fingerprint for a single Matter (INV-09).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressDelta {
    pub digest: String,
    pub kind: ProgressKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProgressKind {
    ReportUpdated,
    CommitAdvanced,
    WorktreeDiffChanged,
    VerificationChanged,
    ToolEvidenceAdded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionGateState {
    pub gate_id: String,
    pub version: u64,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRunState {
    pub identity: RunIdentity,
    pub started_at_ms: u64,
    pub last_heartbeat_ms: u64,
    pub step_count: u64,
    pub user_cancel_requested: bool,
    pub progress_digests: BTreeSet<String>,
}

/// Immutable authoritative aggregate owned by one Matter (INV-07 isolation).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatterAggregate {
    pub matter_id: MatterId,
    pub number: u64,
    pub title: String,
    pub revision: u64,
    pub matter_cancelled_by_user: bool,
    pub no_progress_streak: u32,
    pub open_gate: Option<DecisionGateState>,
    pub active_run: Option<ActiveRunState>,
    pub last_outcome: Option<RunOutcome>,
    pub last_elapsed_ms: Option<u64>,
    pub evidence_sealed: bool,
    pub evidence_records: u64,
    pub attention_flags: BTreeSet<AttentionFlag>,
    pub seen_progress_digests: BTreeSet<String>,
    pub transient_retry_count: u32,
    pub stream_steps: u64,
    pub last_timestamp_ms: u64,
}

impl MatterAggregate {
    pub fn new(matter_id: impl Into<String>, number: u64, title: impl Into<String>) -> Self {
        Self {
            matter_id: MatterId(matter_id.into()),
            number,
            title: strip_title_status_suffix(&title.into()),
            revision: 0,
            matter_cancelled_by_user: false,
            no_progress_streak: 0,
            open_gate: None,
            active_run: None,
            last_outcome: None,
            last_elapsed_ms: None,
            evidence_sealed: false,
            evidence_records: 0,
            attention_flags: BTreeSet::new(),
            seen_progress_digests: BTreeSet::new(),
            transient_retry_count: 0,
            stream_steps: 0,
            last_timestamp_ms: 0,
        }
    }
}

/// Nine-element unified Domain / Driver event stream (ADR 172 §3.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DomainEvent {
    RunAdmitted {
        identity: RunIdentity,
    },
    StreamDelta {
        run_id: RunId,
        step: u64,
    },
    ToolCompleted {
        run_id: RunId,
        denied: bool,
    },
    ProgressRecorded {
        run_id: RunId,
        delta: ProgressDelta,
    },
    AuthorityChanged {
        epoch: u64,
        from: AccessTier,
        to: AccessTier,
        run_id: Option<RunId>,
    },
    ControlDegraded {
        missing_capability: String,
    },
    TransientInfraObserved {
        stage: InfraStage,
        within_ttl: bool,
    },
    GateOpened {
        gate: DecisionGateState,
    },
    GateAnswered {
        gate_id: String,
        version: u64,
    },
    UserCancelRequested {
        run_id: Option<RunId>,
    },
    RunFinished {
        run_id: RunId,
        outcome: RunOutcome,
        evidence_count: u64,
    },
    ReconciledUnknown {
        resolved_as: RunOutcome,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KernelEffect {
    PersistOutcome { run_id: RunId, outcome: RunOutcome },
    SealEvidence { run_id: RunId, count: u64 },
    ScheduleBackoffRetry { stage: InfraStage, attempt: u32 },
    RequestStop { run_id: RunId, cause: CancelCause },
    EmitProjectionDelta { matter_id: MatterId, revision: u64 },
    OpenNoProgressBreakerGate { matter_id: MatterId, streak: u32 },
    IgnoreLateEvent { reason: &'static str },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransitionRejected {
    UserCancelRequiredForCancelledByUser,
    GateVersionMismatch,
    NoActiveRun,
    EvidenceAlreadySealed,
}

/// Sole pure state transition function (ADR 172 §1). Exhaustive match — zero `_ =>`.
pub fn transition(
    state: &MatterAggregate,
    event: &DomainEvent,
    now_ms: u64,
) -> Result<(MatterAggregate, Vec<KernelEffect>), TransitionRejected> {
    let mut next = state.clone();
    let mut effects = Vec::new();
    let effective_now = now_ms.max(next.last_timestamp_ms);

    match event {
        DomainEvent::RunAdmitted { identity } => {
            if let Some(active) = &next.active_run {
                if active.identity.run_id == identity.run_id {
                    // Idempotent admission replay.
                    effects.push(KernelEffect::IgnoreLateEvent {
                        reason: "duplicate_admit",
                    });
                    return Ok((next, effects));
                }
                effects.push(KernelEffect::RequestStop {
                    run_id: active.identity.run_id.clone(),
                    cause: CancelCause::HandoffSuperseded {
                        successor_run_id: identity.run_id.clone(),
                    },
                });
            }
            next.matter_cancelled_by_user = false;
            next.evidence_sealed = false;
            next.last_outcome = None;
            next.transient_retry_count = 0;
            next.attention_flags
                .remove(&AttentionFlag::TransientInfraRetrying);
            next.active_run = Some(ActiveRunState {
                identity: identity.clone(),
                started_at_ms: effective_now,
                last_heartbeat_ms: effective_now,
                step_count: 0,
                user_cancel_requested: false,
                progress_digests: BTreeSet::new(),
            });
            next.revision = next.revision.saturating_add(1);
            next.last_timestamp_ms = effective_now;
            effects.push(KernelEffect::EmitProjectionDelta {
                matter_id: next.matter_id.clone(),
                revision: next.revision,
            });
        }
        DomainEvent::StreamDelta { run_id, step } => {
            let Some(active) = &mut next.active_run else {
                effects.push(KernelEffect::IgnoreLateEvent {
                    reason: "stream_after_terminal",
                });
                return Ok((next, effects));
            };
            if active.identity.run_id != *run_id {
                effects.push(KernelEffect::IgnoreLateEvent {
                    reason: "stream_wrong_run",
                });
                return Ok((next, effects));
            }
            active.step_count = active.step_count.max(*step);
            active.last_heartbeat_ms = effective_now;
            next.stream_steps = next.stream_steps.max(*step);
            next.last_timestamp_ms = effective_now;
        }
        DomainEvent::ToolCompleted { run_id, denied } => {
            let Some(active) = &mut next.active_run else {
                effects.push(KernelEffect::IgnoreLateEvent {
                    reason: "tool_after_terminal",
                });
                return Ok((next, effects));
            };
            if active.identity.run_id != *run_id {
                effects.push(KernelEffect::IgnoreLateEvent {
                    reason: "tool_wrong_run",
                });
                return Ok((next, effects));
            }
            active.last_heartbeat_ms = effective_now;
            next.evidence_records = next.evidence_records.saturating_add(1);
            if *denied {
                next.attention_flags
                    .insert(AttentionFlag::PartialExecutionWithDenials);
                next.attention_flags.insert(AttentionFlag::PermissionDenied);
            }
            next.last_timestamp_ms = effective_now;
        }
        DomainEvent::ProgressRecorded { run_id, delta } => {
            let Some(active) = &mut next.active_run else {
                effects.push(KernelEffect::IgnoreLateEvent {
                    reason: "progress_after_terminal",
                });
                return Ok((next, effects));
            };
            if active.identity.run_id != *run_id {
                effects.push(KernelEffect::IgnoreLateEvent {
                    reason: "progress_wrong_run",
                });
                return Ok((next, effects));
            }
            if !delta.delta_is_empty() {
                active.progress_digests.insert(delta.digest.clone());
                if matches!(delta.kind, ProgressKind::WorktreeDiffChanged) {
                    next.attention_flags
                        .insert(AttentionFlag::ZeroCommitDirtyWorktree);
                }
            }
            next.last_timestamp_ms = effective_now;
        }
        DomainEvent::AuthorityChanged {
            epoch: _,
            from,
            to,
            run_id,
        } => {
            let downgraded = *to < *from;
            if downgraded && let Some(active) = next.active_run.take() {
                if run_id
                    .as_ref()
                    .is_none_or(|id| *id == active.identity.run_id)
                {
                    let elapsed = effective_now.saturating_sub(active.started_at_ms);
                    let outcome = RunOutcome::Interrupted {
                        cause: CancelCause::PolicyRevoked {
                            from: *from,
                            to: *to,
                        },
                        elapsed_ms: elapsed,
                    };
                    next.last_outcome = Some(outcome.clone());
                    next.last_elapsed_ms = Some(elapsed);
                    next.evidence_sealed = true;
                    next.revision = next.revision.saturating_add(1);
                    next.last_timestamp_ms = effective_now;
                    effects.push(KernelEffect::RequestStop {
                        run_id: active.identity.run_id.clone(),
                        cause: CancelCause::PolicyRevoked {
                            from: *from,
                            to: *to,
                        },
                    });
                    effects.push(KernelEffect::PersistOutcome {
                        run_id: active.identity.run_id,
                        outcome,
                    });
                    effects.push(KernelEffect::EmitProjectionDelta {
                        matter_id: next.matter_id.clone(),
                        revision: next.revision,
                    });
                } else {
                    next.active_run = Some(active);
                    effects.push(KernelEffect::IgnoreLateEvent {
                        reason: "authority_wrong_run",
                    });
                }
            }
        }
        DomainEvent::ControlDegraded { .. } => {
            next.attention_flags.insert(AttentionFlag::ControlDegraded);
            next.revision = next.revision.saturating_add(1);
            next.last_timestamp_ms = effective_now;
            effects.push(KernelEffect::EmitProjectionDelta {
                matter_id: next.matter_id.clone(),
                revision: next.revision,
            });
        }
        DomainEvent::TransientInfraObserved { stage, within_ttl } => {
            // Q2 invariant (INV-04, INV-08): NEVER kill or mark cancelled while within TTL.
            if *within_ttl {
                next.transient_retry_count = next.transient_retry_count.saturating_add(1);
                next.attention_flags
                    .insert(AttentionFlag::TransientInfraRetrying);
                next.last_timestamp_ms = effective_now;
                effects.push(KernelEffect::ScheduleBackoffRetry {
                    stage: *stage,
                    attempt: next.transient_retry_count,
                });
            } else if let Some(active) = next.active_run.take() {
                let elapsed = effective_now.saturating_sub(active.started_at_ms);
                let cause = CancelCause::InfraUnavailable { stage: *stage };
                let outcome = RunOutcome::Interrupted {
                    cause: cause.clone(),
                    elapsed_ms: elapsed,
                };
                next.last_outcome = Some(outcome.clone());
                next.last_elapsed_ms = Some(elapsed);
                next.evidence_sealed = true;
                next.revision = next.revision.saturating_add(1);
                next.last_timestamp_ms = effective_now;
                effects.push(KernelEffect::RequestStop {
                    run_id: active.identity.run_id.clone(),
                    cause,
                });
                effects.push(KernelEffect::PersistOutcome {
                    run_id: active.identity.run_id,
                    outcome,
                });
                effects.push(KernelEffect::EmitProjectionDelta {
                    matter_id: next.matter_id.clone(),
                    revision: next.revision,
                });
            }
        }
        DomainEvent::GateOpened { gate } => {
            next.open_gate = Some(gate.clone());
            next.revision = next.revision.saturating_add(1);
            next.last_timestamp_ms = effective_now;
            effects.push(KernelEffect::EmitProjectionDelta {
                matter_id: next.matter_id.clone(),
                revision: next.revision,
            });
        }
        DomainEvent::GateAnswered { gate_id, version } => {
            let Some(open) = &next.open_gate else {
                effects.push(KernelEffect::IgnoreLateEvent {
                    reason: "gate_already_closed",
                });
                return Ok((next, effects));
            };
            if open.gate_id != *gate_id || open.version != *version {
                return Err(TransitionRejected::GateVersionMismatch);
            }
            next.open_gate = None;
            next.revision = next.revision.saturating_add(1);
            next.last_timestamp_ms = effective_now;
            effects.push(KernelEffect::EmitProjectionDelta {
                matter_id: next.matter_id.clone(),
                revision: next.revision,
            });
        }
        DomainEvent::UserCancelRequested { run_id } => {
            if let Some(active) = &mut next.active_run {
                if run_id
                    .as_ref()
                    .is_none_or(|id| *id == active.identity.run_id)
                {
                    active.user_cancel_requested = true;
                }
            } else if run_id.is_none() {
                next.matter_cancelled_by_user = true;
                next.open_gate = None;
                next.last_outcome = Some(RunOutcome::CancelledByUser);
            }
            if run_id.is_none() {
                next.matter_cancelled_by_user = true;
            }
            next.revision = next.revision.saturating_add(1);
            next.last_timestamp_ms = effective_now;
            effects.push(KernelEffect::EmitProjectionDelta {
                matter_id: next.matter_id.clone(),
                revision: next.revision,
            });
        }
        DomainEvent::RunFinished {
            run_id,
            outcome,
            evidence_count,
        } => {
            let Some(active) = next.active_run.clone() else {
                // INV-12: Terminal state is monotonic; ignore duplicate/late finishes.
                effects.push(KernelEffect::IgnoreLateEvent {
                    reason: "finish_after_terminal",
                });
                return Ok((next, effects));
            };
            if active.identity.run_id != *run_id {
                effects.push(KernelEffect::IgnoreLateEvent {
                    reason: "finish_wrong_run",
                });
                return Ok((next, effects));
            }
            // INV-05: Only an explicit UserCancelRequested event may yield CancelledByUser.
            if matches!(outcome, RunOutcome::CancelledByUser)
                && !active.user_cancel_requested
                && !next.matter_cancelled_by_user
            {
                return Err(TransitionRejected::UserCancelRequiredForCancelledByUser);
            }
            let elapsed = effective_now.saturating_sub(active.started_at_ms);
            next.active_run = None;
            next.attention_flags
                .remove(&AttentionFlag::TransientInfraRetrying);
            next.transient_retry_count = 0;

            // INV-09: Progress is strictly orthogonal to attention_flags.
            if let RunOutcome::Completed { .. } = outcome {
                let has_new_progress = active
                    .progress_digests
                    .iter()
                    .any(|d| !next.seen_progress_digests.contains(d));
                if has_new_progress {
                    next.seen_progress_digests.extend(active.progress_digests);
                    next.no_progress_streak = 0;
                } else {
                    next.no_progress_streak = next.no_progress_streak.saturating_add(1);
                    if next.no_progress_streak >= 3 && next.open_gate.is_none() {
                        next.open_gate = Some(DecisionGateState {
                            gate_id: format!("breaker-{}-{}", next.matter_id.0, next.revision + 1),
                            version: 1,
                            summary: "consecutive_no_progress".into(),
                        });
                        effects.push(KernelEffect::OpenNoProgressBreakerGate {
                            matter_id: next.matter_id.clone(),
                            streak: next.no_progress_streak,
                        });
                    }
                }
            }

            next.last_outcome = Some(outcome.clone());
            next.last_elapsed_ms = Some(elapsed);
            next.evidence_records = next.evidence_records.max(*evidence_count);
            next.evidence_sealed = true;
            next.revision = next.revision.saturating_add(1);
            next.last_timestamp_ms = effective_now;
            effects.push(KernelEffect::SealEvidence {
                run_id: run_id.clone(),
                count: next.evidence_records,
            });
            effects.push(KernelEffect::PersistOutcome {
                run_id: run_id.clone(),
                outcome: outcome.clone(),
            });
            effects.push(KernelEffect::EmitProjectionDelta {
                matter_id: next.matter_id.clone(),
                revision: next.revision,
            });
        }
        DomainEvent::ReconciledUnknown { resolved_as } => {
            if !matches!(
                next.last_outcome,
                Some(RunOutcome::OutcomeUnknown { .. })
                    | Some(RunOutcome::Failed {
                        effect_uncertainty: EffectUncertainty::PossibleSideEffect,
                        ..
                    })
            ) {
                effects.push(KernelEffect::IgnoreLateEvent {
                    reason: "not_unknown",
                });
                return Ok((next, effects));
            }
            if matches!(resolved_as, RunOutcome::CancelledByUser) && !next.matter_cancelled_by_user
            {
                return Err(TransitionRejected::UserCancelRequiredForCancelledByUser);
            }
            next.last_outcome = Some(resolved_as.clone());
            next.revision = next.revision.saturating_add(1);
            next.last_timestamp_ms = effective_now;
            effects.push(KernelEffect::EmitProjectionDelta {
                matter_id: next.matter_id.clone(),
                revision: next.revision,
            });
        }
    }
    Ok((next, effects))
}

impl ProgressDelta {
    fn delta_is_empty(&self) -> bool {
        self.digest.trim().is_empty()
    }
}

/// Strip duplicated `· 需要拍板` / `· 已汇报结果` / status suffixes from titles (INV-03).
pub fn strip_title_status_suffix(raw: &str) -> String {
    let trimmed = raw.trim();
    const SUFFIXES: &[&str] = &[
        " · 需要拍板",
        " · 需要你",
        " · 已汇报结果",
        " · 部分已执行",
        " · 执行中断",
        " · 执行失败",
        " · 已取消",
        " · 已暂停",
        " · 执行中",
        " · 已完成",
        " · 等待确认",
        " · Needs decision",
        " · Needs you",
        " · Cancelled",
        " · Interrupted",
        " · Failed",
    ];
    for suffix in SUFFIXES {
        if let Some(base) = trimmed.strip_suffix(suffix) {
            return base.trim_end().to_owned();
        }
    }
    trimmed.to_owned()
}

/// Returns `true` when a Run/Worker `state` or `hostStatus` represents a
/// terminal, paused, blocked, unknown, or otherwise non-executing state.
/// Single source of truth shared by `matter/projection.rs` (`matter_run_live`)
/// and `directory/list_projection.rs` (`is_live_sidebar_worker`) (r45 Chain I).
pub fn is_terminal_or_inactive_status(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "settled"
            | "effect_unknown"
            | "awaiting_outcome"
            | "unknown"
            | "blocked"
            | "paused"
            | "interrupted"
            | "completed"
            | "result_ready"
            | "accepted"
            | "abandoned"
            | "stopped"
            | "idle"
            | "delivered"
            | "done"
            | "succeeded"
            | "failed"
            | "verification_failed"
            | "cancelled"
            | "canceled"
            | "superseded"
            | "waiting_user"
            | "needs_you"
            | "needs_user"
    )
}

/// Single-source predicate deciding whether a Matter run should be treated as
/// actively running (`isActive = true`) in Matter detail projections and stop controls.
pub fn is_live_run_state(state: Option<&str>, host_status: Option<&str>) -> bool {
    !state.is_some_and(is_terminal_or_inactive_status)
        && !host_status.is_some_and(is_terminal_or_inactive_status)
}

/// Single-source left-sidebar active sub-worker membership predicate (Item #735 + r45 Chain I).
pub fn is_live_sidebar_worker(
    status: &str,
    host_status: Option<&str>,
    matter_terminal: bool,
    matter_needs_you: bool,
    has_open_gate: bool,
) -> bool {
    if matter_terminal {
        return false;
    }
    let st = status.trim().to_ascii_lowercase();
    let hs = host_status
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if is_terminal_or_inactive_status(&st) || is_terminal_or_inactive_status(&hs) {
        return false;
    }
    if hs == "awaiting_approval" || st == "awaiting_approval" {
        return !has_open_gate && !matter_needs_you;
    }
    if hs == "waiting_agent" || st == "waiting_agent" {
        return !has_open_gate && !matter_needs_you;
    }
    if st == "waiting" {
        return false;
    }
    matches!(
        st.as_str(),
        "running" | "starting" | "working" | "verifying" | "queued" | "reserved" | "stopping"
    )
}

/// Strips internal host-protocol headers (`deliveryContract: ...` and `REPORT_FORMAT`)
/// and deduplicates a leading `# title` + `goal` echo from stored `spec.md` purely for
/// human-facing display. Never modifies stored `spec.md` bytes on disk (r45 Chain J).
pub fn sanitize_spec_markdown_for_display(raw: &str, title: &str, goal: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut idx = 0usize;

    // 1. Drop leading blank lines, `deliveryContract:` metadata line, and REPORT_FORMAT block.
    while idx < lines.len() {
        let trimmed = lines[idx].trim();
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("deliverycontract:") || lower.starts_with("deliverycontract=") {
            idx += 1;
            continue;
        }
        if trimmed.starts_with("Write report.md in clear, concise Markdown.")
            || (trimmed.contains("Write report.md in clear, concise Markdown")
                && trimmed.contains("commit_task_changes"))
        {
            while idx < lines.len() && !lines[idx].trim().is_empty() {
                idx += 1;
            }
            continue;
        }
        break;
    }

    // 2. Skip leading `# <title>` if it duplicates the Matter title (optionally prefixed with `#N `).
    fn norm_title(s: &str) -> &str {
        let t = s.trim();
        let t = t.strip_prefix('#').map(str::trim_start).unwrap_or(t);
        if let Some(rest) = t.strip_prefix('#') {
            let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
            if digits > 0 {
                return rest[digits..].trim();
            }
        }
        t
    }
    let expected_title = norm_title(title);
    if !expected_title.is_empty()
        && idx < lines.len()
        && let Some(heading) = lines[idx].trim().strip_prefix('#')
    {
        let h = heading.trim_start_matches('#').trim();
        if norm_title(h) == expected_title {
            idx += 1;
            while idx < lines.len() && lines[idx].trim().is_empty() {
                idx += 1;
            }
        }
    }

    // 3. Skip leading paragraph duplicating `goal` (or first non-empty line of `goal`).
    let goal_trimmed = goal.trim();
    let goal_first = goal_trimmed
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if !goal_first.is_empty() && idx < lines.len() {
        let mut end = idx;
        while end < lines.len() && !lines[end].trim().is_empty() {
            end += 1;
        }
        let para = lines[idx..end]
            .iter()
            .map(|l| l.trim())
            .collect::<Vec<_>>()
            .join("\n");
        if para == goal_trimmed || para == goal_first {
            idx = end;
            while idx < lines.len() && lines[idx].trim().is_empty() {
                idx += 1;
            }
        }
    }

    // Also strip any stray `deliveryContract:` or `REPORT_FORMAT` paragraph appearing later
    // in case a legacy spec wrapped the header differently.
    let mut kept = Vec::new();
    let mut in_boilerplate_para = false;
    for line in &lines[idx..] {
        let trimmed = line.trim();
        if in_boilerplate_para {
            if trimmed.is_empty() {
                in_boilerplate_para = false;
            }
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("deliverycontract:") {
            continue;
        }
        if trimmed.starts_with("Write report.md in clear, concise Markdown.") {
            in_boilerplate_para = true;
            continue;
        }
        kept.push(*line);
    }
    kept.join("\n").trim().to_owned()
}

/// Single authoritative presentation consumed identically by all 7 surfaces (ADR 172 §1.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatterPresentationV2 {
    pub visibility: VisibilityBucket,
    pub primary_state: MatterPrimaryState,
    pub tone: SemanticTone,
    pub badge: String,
    pub title: String,
    pub detail_line: Option<String>,
    pub elapsed_ms: Option<u64>,
    pub shows_unknown_effect_warning: bool,
    pub allowed_actions: BTreeSet<MatterAction>,
    pub attention_flags: BTreeSet<AttentionFlag>,
}

/// Sole authoritative projection function (`INV-02`, `INV-03`, `INV-05`, `INV-06`).
pub fn project_matter_v2(state: &MatterAggregate, locale: Locale) -> MatterPresentationV2 {
    let title = strip_title_status_suffix(&state.title);
    let flags = state.attention_flags.clone();
    let elapsed_ms = state.last_elapsed_ms;

    // Priority 1 (INV-02): Open Gate + non-user-cancelled Matter ALWAYS stays active & NeedsYou!
    if state.open_gate.is_some() && !state.matter_cancelled_by_user {
        let mut actions = BTreeSet::new();
        actions.insert(MatterAction::AnswerGate);
        actions.insert(MatterAction::OpenDetail);
        actions.insert(MatterAction::Close);
        return MatterPresentationV2 {
            visibility: VisibilityBucket::NeedsYou,
            primary_state: MatterPrimaryState::NeedsUser,
            tone: SemanticTone::Warn,
            badge: match locale {
                Locale::Zh => "需要你",
                Locale::En => "Needs you",
            }
            .into(),
            title,
            detail_line: Some(
                match locale {
                    Locale::Zh => "等待你拍板确认",
                    Locale::En => "Waiting for your decision",
                }
                .into(),
            ),
            elapsed_ms,
            shows_unknown_effect_warning: false,
            allowed_actions: actions,
            attention_flags: flags,
        };
    }

    // Priority 2: Active running execution.
    if state.active_run.is_some() {
        let mut actions = BTreeSet::new();
        actions.insert(MatterAction::Stop);
        actions.insert(MatterAction::OpenDetail);
        return MatterPresentationV2 {
            visibility: VisibilityBucket::Active,
            primary_state: MatterPrimaryState::Running,
            tone: SemanticTone::Active,
            badge: match locale {
                Locale::Zh => "执行中",
                Locale::En => "Running",
            }
            .into(),
            title,
            detail_line: if flags.contains(&AttentionFlag::TransientInfraRetrying) {
                Some(
                    match locale {
                        Locale::Zh => "正在重试本地状态同步",
                        Locale::En => "Retrying local state sync",
                    }
                    .into(),
                )
            } else {
                None
            },
            elapsed_ms,
            shows_unknown_effect_warning: false,
            allowed_actions: actions,
            attention_flags: flags,
        };
    }

    // Priority 3: Terminal outcome projection (exhaustive, zero string guesswork).
    let mut actions = BTreeSet::new();
    actions.insert(MatterAction::OpenDetail);
    match &state.last_outcome {
        None => MatterPresentationV2 {
            visibility: VisibilityBucket::Queued,
            primary_state: MatterPrimaryState::Pending,
            tone: SemanticTone::Neutral,
            badge: match locale {
                Locale::Zh => "待启动",
                Locale::En => "Pending",
            }
            .into(),
            title,
            detail_line: None,
            elapsed_ms,
            shows_unknown_effect_warning: false,
            allowed_actions: actions,
            attention_flags: flags,
        },
        Some(RunOutcome::Completed { has_report, .. }) => {
            actions.insert(MatterAction::Rerun);
            MatterPresentationV2 {
                visibility: VisibilityBucket::Archived,
                primary_state: MatterPrimaryState::Completed,
                tone: SemanticTone::Success,
                badge: match (locale, has_report) {
                    (Locale::Zh, true) => "已汇报结果",
                    (Locale::Zh, false) => "已完成",
                    (Locale::En, true) => "Report ready",
                    (Locale::En, false) => "Completed",
                }
                .into(),
                title,
                detail_line: None,
                elapsed_ms,
                shows_unknown_effect_warning: false,
                allowed_actions: actions,
                attention_flags: flags,
            }
        }
        Some(RunOutcome::CancelledByUser) => {
            actions.insert(MatterAction::Rerun);
            MatterPresentationV2 {
                visibility: VisibilityBucket::Archived,
                primary_state: MatterPrimaryState::Cancelled,
                tone: SemanticTone::Neutral,
                badge: match locale {
                    Locale::Zh => "已取消",
                    Locale::En => "Cancelled",
                }
                .into(),
                title,
                detail_line: None,
                elapsed_ms,
                shows_unknown_effect_warning: false,
                allowed_actions: actions,
                attention_flags: flags,
            }
        }
        Some(RunOutcome::Interrupted {
            cause,
            elapsed_ms: ms,
        }) => {
            actions.insert(MatterAction::Rerun);
            actions.insert(MatterAction::Close);
            if matches!(cause, CancelCause::PolicyRevoked { .. }) {
                actions.insert(MatterAction::OpenPermissions);
            }
            MatterPresentationV2 {
                visibility: VisibilityBucket::NeedsYou,
                primary_state: MatterPrimaryState::Interrupted,
                tone: SemanticTone::Warn,
                badge: match locale {
                    Locale::Zh => "执行中断",
                    Locale::En => "Interrupted",
                }
                .into(),
                title,
                detail_line: Some(cause.label(locale).into()),
                elapsed_ms: Some(*ms),
                shows_unknown_effect_warning: false,
                allowed_actions: actions,
                attention_flags: flags,
            }
        }
        Some(
            outcome @ RunOutcome::Failed {
                code,
                elapsed_ms: ms,
                ..
            },
        ) => {
            actions.insert(MatterAction::Rerun);
            actions.insert(MatterAction::Close);
            let show_unknown = outcome.shows_unknown_effect();
            if show_unknown {
                actions.insert(MatterAction::ReconcileUnknown);
            }
            MatterPresentationV2 {
                visibility: VisibilityBucket::NeedsYou,
                primary_state: MatterPrimaryState::Failed,
                tone: SemanticTone::Danger,
                badge: match locale {
                    Locale::Zh => "执行失败",
                    Locale::En => "Failed",
                }
                .into(),
                title,
                detail_line: Some(code.clone()),
                elapsed_ms: Some(*ms),
                shows_unknown_effect_warning: show_unknown,
                allowed_actions: actions,
                attention_flags: flags,
            }
        }
        Some(
            outcome @ RunOutcome::OutcomeUnknown {
                reason,
                elapsed_ms: ms,
            },
        ) => {
            actions.insert(MatterAction::ReconcileUnknown);
            actions.insert(MatterAction::Close);
            MatterPresentationV2 {
                visibility: VisibilityBucket::NeedsYou,
                primary_state: MatterPrimaryState::EffectUnknown,
                tone: SemanticTone::Warn,
                badge: match locale {
                    Locale::Zh => "待对账",
                    Locale::En => "Needs reconciliation",
                }
                .into(),
                title,
                detail_line: Some(reason.clone()),
                elapsed_ms: Some(*ms),
                shows_unknown_effect_warning: outcome.shows_unknown_effect(),
                allowed_actions: actions,
                attention_flags: flags,
            }
        }
    }
}

/// Zero-DDL read boundary adapter upgrading historical frozen `v10` rows
/// without mutating `schema.sql` or persisted Evidence (ADR 172 §1.3).
pub fn from_legacy_row(
    matter_status: &str,
    execution_outcome: Option<&str>,
    failure_reason_code: Option<&str>,
    elapsed_ms: u64,
) -> RunOutcome {
    let reason = failure_reason_code.map(str::trim).unwrap_or("");
    if matter_status == "cancelled" {
        return RunOutcome::CancelledByUser;
    }
    match execution_outcome.map(str::trim) {
        Some("completed") => RunOutcome::Completed {
            has_report: true,
            worktree_digest: None,
        },
        Some("unknown") => RunOutcome::OutcomeUnknown {
            reason: if reason.is_empty() {
                "execution_outcome_unknown".into()
            } else {
                reason.into()
            },
            elapsed_ms,
        },
        Some("failed") => RunOutcome::Failed {
            code: if reason.is_empty() {
                "runtime_turn_failed".into()
            } else {
                reason.into()
            },
            effect_uncertainty: if reason == "execution_outcome_unknown" {
                EffectUncertainty::PossibleSideEffect
            } else {
                EffectUncertainty::None
            },
            elapsed_ms,
        },
        Some("cancelled" | "interrupted") => {
            if let Some(cause) = classify_non_user_cause(reason) {
                RunOutcome::Interrupted { cause, elapsed_ms }
            } else if matches!(reason, "user_cancelled" | "user_cancel" | "user_withdrawn") {
                RunOutcome::CancelledByUser
            } else if execution_outcome == Some("interrupted") {
                RunOutcome::Interrupted {
                    cause: CancelCause::EngineInterrupted {
                        detail: reason.into(),
                    },
                    elapsed_ms,
                }
            } else {
                RunOutcome::CancelledByUser
            }
        }
        _ => RunOutcome::OutcomeUnknown {
            reason: "unrecorded_outcome".into(),
            elapsed_ms,
        },
    }
}

pub fn classify_non_user_cause(raw: &str) -> Option<CancelCause> {
    match raw.trim() {
        "policy_revoked" | "runtime_authority_changed" | "authority_changed" => {
            Some(CancelCause::PolicyRevoked {
                from: AccessTier::FullLocal,
                to: AccessTier::RestrictedLocal,
            })
        }
        "host_lease_takeover" => Some(CancelCause::HostLeaseTakeover),
        "lease_lost" | "lease_heartbeat_timeout" => Some(CancelCause::LeaseHeartbeatTimeout),
        "watcher_lost" => Some(CancelCause::InfraUnavailable {
            stage: InfraStage::WatcherSubscribe,
        }),
        "authority_check_unavailable" | "infra_unavailable" => {
            Some(CancelCause::InfraUnavailable {
                stage: InfraStage::PolicyRead,
            })
        }
        "approval_interleaved"
        | "runtime_approval_interleaved"
        | "approval_expired"
        | "runtime_approval_expired" => Some(CancelCause::ApprovalExpired),
        "host_handoff_replaced" | "matter handoff" => Some(CancelCause::HandoffSuperseded {
            successor_run_id: RunId(String::new()),
        }),
        "host_shutdown" => Some(CancelCause::HostShutdown),
        "stream_dropped" => Some(CancelCause::StreamDropped),
        "safety_breaker" => Some(CancelCause::SafetyBreaker),
        "engine_interrupted" => Some(CancelCause::EngineInterrupted {
            detail: "engine_interrupted".into(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_identity() -> RunIdentity {
        RunIdentity {
            run_id: RunId("run-1".into()),
            turn_id: TurnId("turn-1".into()),
            assistant_message_id: MessageId("msg-1".into()),
        }
    }

    #[test]
    fn open_gate_overrides_prior_interrupted_or_cancelled_run() {
        let mut agg = MatterAggregate::new("m-71", 71, "排查沙箱 · 需要拍板");
        assert_eq!(agg.title, "排查沙箱");
        let (next, _) = transition(
            &agg,
            &DomainEvent::RunAdmitted {
                identity: sample_identity(),
            },
            100,
        )
        .unwrap();
        let (next, _) = transition(
            &next,
            &DomainEvent::RunFinished {
                run_id: RunId("run-1".into()),
                outcome: RunOutcome::Interrupted {
                    cause: CancelCause::SafetyBreaker,
                    elapsed_ms: 8_000,
                },
                evidence_count: 5,
            },
            8_100,
        )
        .unwrap();
        let (next, _) = transition(
            &next,
            &DomainEvent::GateOpened {
                gate: DecisionGateState {
                    gate_id: "g-1".into(),
                    version: 1,
                    summary: "continue?".into(),
                },
            },
            8_200,
        )
        .unwrap();
        agg = next;
        let view = project_matter_v2(&agg, Locale::Zh);
        assert_eq!(view.visibility, VisibilityBucket::NeedsYou);
        assert_eq!(view.badge, "需要你");
        assert_eq!(view.title, "排查沙箱");
        assert!(view.allowed_actions.contains(&MatterAction::AnswerGate));
    }

    #[test]
    fn rejects_cancelled_by_user_without_explicit_user_event() {
        let agg = MatterAggregate::new("m-75", 75, "长任务");
        let (running, _) = transition(
            &agg,
            &DomainEvent::RunAdmitted {
                identity: sample_identity(),
            },
            10,
        )
        .unwrap();
        let err = transition(
            &running,
            &DomainEvent::RunFinished {
                run_id: RunId("run-1".into()),
                outcome: RunOutcome::CancelledByUser,
                evidence_count: 1,
            },
            100,
        );
        assert_eq!(
            err.unwrap_err(),
            TransitionRejected::UserCancelRequiredForCancelledByUser
        );
    }

    #[test]
    fn current_work_remains_visible_until_resolved_or_explicitly_cancelled() {
        let mut state = MatterAggregate::new("work", 1, "Work");
        let group = |s: &MatterAggregate| project_matter_v2(s, Locale::Zh).visibility;
        assert_eq!(group(&state), VisibilityBucket::Queued);
        for outcome in ["failed", "interrupted", "unknown"] {
            state.last_outcome = Some(from_legacy_row("in_progress", Some(outcome), None, 17));
            assert_eq!(group(&state), VisibilityBucket::NeedsYou);
            state.last_outcome = Some(from_legacy_row("cancelled", Some(outcome), None, 17));
            assert_eq!(group(&state), VisibilityBucket::Archived);
        }
        state.last_outcome = Some(from_legacy_row("delivered", Some("completed"), None, 18));
        assert_eq!(group(&state), VisibilityBucket::Archived);
    }

    #[test]
    fn legacy_row_upgrades_non_user_cancelled_to_interrupted() {
        let out = from_legacy_row(
            "paused",
            Some("cancelled"),
            Some("runtime_authority_changed"),
            480_000,
        );
        assert!(matches!(
            out,
            RunOutcome::Interrupted {
                cause: CancelCause::PolicyRevoked { .. },
                elapsed_ms: 480_000
            }
        ));
        assert!(!out.shows_unknown_effect());
    }

    #[test]
    fn r45_live_state_predicates_exclude_inactive_and_paused() {
        for status in [
            "settled",
            "effect_unknown",
            "awaiting_outcome",
            "unknown",
            "blocked",
            "paused",
            "interrupted",
            "completed",
            "result_ready",
            "accepted",
            "abandoned",
            "stopped",
            "idle",
            "delivered",
            "done",
            "succeeded",
            "failed",
            "cancelled",
            "superseded",
        ] {
            assert!(
                !is_live_run_state(Some(status), None),
                "run state {status} must not be live"
            );
            assert!(
                !is_live_run_state(Some("running"), Some(status)),
                "host_status {status} must not be live"
            );
            assert!(
                !is_live_sidebar_worker(status, None, false, false, false),
                "sidebar worker {status} must not be live"
            );
        }
        assert!(is_live_run_state(Some("running"), Some("running")));
        assert!(is_live_sidebar_worker("queued", None, false, false, false));
        assert!(!is_live_sidebar_worker("running", None, true, false, false));
    }

    #[test]
    fn r45_sanitize_spec_markdown_strips_protocol_boilerplate_and_dupes() {
        let raw = concat!(
            "deliveryContract: \"research_report\"\n",
            "Write report.md in clear, concise Markdown. Summarize the scope, objective actions/evidence observed, and commit cleanly using commit_task_changes tool when available.\n\n",
            "# 查清设置入口比同排控件偏高的原因\n\n",
            "定位底栏设置按钮与右侧图标错位 8pt 的根因。\n\n",
            "### 排查范围\n",
            "- 检查 button.rs 默认 self_start()\n",
        );
        let cleaned = sanitize_spec_markdown_for_display(
            raw,
            "查清设置入口比同排控件偏高的原因",
            "定位底栏设置按钮与右侧图标错位 8pt 的根因。",
        );
        assert!(!cleaned.contains("deliveryContract"));
        assert!(!cleaned.contains("Write report.md"));
        assert!(!cleaned.contains("查清设置入口比同排控件偏高的原因"));
        assert!(!cleaned.contains("定位底栏设置按钮与右侧图标错位 8pt 的根因。"));
        assert!(cleaned.contains("### 排查范围"));
        assert!(cleaned.contains("button.rs"));
    }
}
