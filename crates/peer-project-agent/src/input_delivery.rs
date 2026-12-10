//! Read-only diagnostic contract shared by the local Bot hosts.
use crate::now_iso;
use peer_protocol::HostSurface;
use serde::Serialize;
use std::{path::Path, time::Duration};
use tokio::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputDeliveryStage {
    Lease,
    Recovery,
    Queue,
    Consume,
    Commit,
    Model,
    Execution,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputDeliveryBlocker {
    pub stage: InputDeliveryStage,
    pub error_code: &'static str,
    pub pending_count: Option<u32>,
    pub lease_owner_surface: Option<HostSurface>,
    pub held_by_other_host: bool,
    pub updated_at: String,
    pub suggested_actions: &'static [&'static str],
}

impl InputDeliveryBlocker {
    pub fn new(stage: InputDeliveryStage, code: &str, pending_count: Option<u32>) -> Self {
        use InputDeliveryStage::*;
        let error_code = account_admission_code(code).unwrap_or(match code {
            "CORRUPT_INPUT_QUEUE" => "CORRUPT_INPUT_QUEUE",
            "CORRUPT_INPUT_CURSOR" => "CORRUPT_INPUT_CURSOR",
            "INVALID_QUEUED_INPUT" => "INVALID_QUEUED_INPUT",
            "INPUT_QUEUE_LIMIT" => "INPUT_QUEUE_LIMIT",
            "BACKGROUND_HISTORY_CORRUPT" => "BACKGROUND_HISTORY_CORRUPT",
            "BACKGROUND_HISTORY_LIMIT" => "BACKGROUND_HISTORY_LIMIT",
            "BACKGROUND_VERSION_CHANGED" => "BACKGROUND_VERSION_CHANGED",
            "LEASE_HELD_BY_OTHER" => "LEASE_HELD_BY_OTHER",
            "MODEL_UNAVAILABLE" => "MODEL_UNAVAILABLE",
            "MODEL_PREPARATION_TIMEOUT" => "MODEL_PREPARATION_TIMEOUT",
            "MODEL_AUTH_REJECTED" => "MODEL_AUTH_REJECTED",
            "MODEL_CIRCUIT_OPEN" => "MODEL_CIRCUIT_OPEN",
            "MODEL_USAGE_LIMIT" => "MODEL_USAGE_LIMIT",
            _ => match stage {
                Lease => "LEASE_UNAVAILABLE",
                Recovery => "RECOVERY_FAILED",
                Queue => "INPUT_QUEUE_UNAVAILABLE",
                Consume => "INPUT_CONSUME_FAILED",
                Commit => "INPUT_COMMIT_FAILED",
                Model => "MODEL_UNAVAILABLE",
                Execution => "INPUT_EXECUTION_FAILED",
            },
        });
        Self {
            stage,
            error_code,
            pending_count,
            lease_owner_surface: None,
            held_by_other_host: false,
            updated_at: now_iso(),
            suggested_actions: match stage {
                Model => &["retry", "open_settings"],
                _ => &["retry", "open_diagnostics"],
            },
        }
    }

    pub fn held(surface: HostSurface, pending_count: Option<u32>) -> Self {
        let mut blocker = Self::new(
            InputDeliveryStage::Lease,
            "LEASE_HELD_BY_OTHER",
            pending_count,
        );
        blocker.lease_owner_surface = Some(surface);
        blocker.held_by_other_host = true;
        blocker.suggested_actions = &["take_over"];
        blocker
    }

    pub fn same_condition(&self, other: &Self) -> bool {
        self.stage == other.stage
            && self.error_code == other.error_code
            && self.pending_count == other.pending_count
            && self.lease_owner_surface == other.lease_owner_surface
            && self.held_by_other_host == other.held_by_other_host
    }
}

/// The chat-top execution banner is only for an input that never reached the
/// engine and has no in-thread failure card to carry the retry. A turn that
/// already ran, or that already persisted a failure card, owns the failure.
pub fn stack_execution_failure_banner(
    ended_in_failure: bool,
    engine_reached: bool,
    failure_card_in_thread: bool,
) -> bool {
    ended_in_failure && !engine_reached && !failure_card_in_thread
}

/// Evaluate whether a foreground tick should stack the top-level
/// `INPUT_EXECUTION_FAILED` delivery blocker banner.
pub fn should_stack_execution_failure_banner(report: &crate::ForegroundTickReport) -> bool {
    if report.delivery_commit_failed {
        return false;
    }
    let Some(turn) = report.last_turn.as_ref() else {
        return false;
    };
    let ended_in_failure = matches!(
        turn.end,
        crate::TurnEndKind::Failed { .. } | crate::TurnEndKind::CircuitOpen
    );
    !turn.has_thread_failure_hold()
        && stack_execution_failure_banner(
            ended_in_failure,
            report.bot_turns_run > 0,
            turn.has_in_thread_failure_card(),
        )
}

/// Stable public categories for failure before the provider receives an input.
pub fn account_admission_code(code: &str) -> Option<&'static str> {
    match code {
        "config_lock_busy" => Some("config_lock_busy"),
        "account_db_busy" => Some("account_db_busy"),
        "account_version_changed" | "frozen_account_changed" => Some("account_version_changed"),
        "account_state_unavailable" => Some("account_state_unavailable"),
        _ => None,
    }
}

const ADMISSION_BACKOFF: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(8),
];

pub(crate) struct AccountAdmissionHold {
    pub input_id: String,
    pub code: &'static str,
    pub updated_at: String,
    failures: usize,
    retry_at: Option<Instant>,
    source_revision: Option<String>,
}

impl AccountAdmissionHold {
    pub fn failed(
        previous: Option<&Self>,
        input_id: &str,
        code: &'static str,
        home: &Path,
    ) -> Self {
        let failures = previous
            .filter(|hold| hold.input_id == input_id && hold.code == code)
            .map_or(1, |hold| hold.failures.saturating_add(1));
        let retry_at = ADMISSION_BACKOFF
            .get(failures - 1)
            .map(|delay| Instant::now() + *delay);
        Self {
            input_id: input_id.to_owned(),
            code,
            updated_at: now_iso(),
            failures,
            retry_at,
            source_revision: (retry_at.is_none())
                .then(|| peer_store::usage_accounts::UsageAccounts::source_revision(home).ok())
                .flatten(),
        }
    }

    pub fn is_held(&self) -> bool {
        self.retry_at.is_none()
    }

    pub fn ready(&self, home: &Path) -> bool {
        if let Some(at) = self.retry_at {
            return Instant::now() >= at;
        }
        match self.code {
            "config_lock_busy" => peer_store::ModelConfigStore::new(home)
                .begin(Duration::ZERO, None)
                .and_then(|lock| lock.finish())
                .is_ok(),
            "account_db_busy" => {
                use rusqlite::{Connection, OpenFlags, TransactionBehavior};
                let conn = Connection::open_with_flags(
                    home.join("usage-accounts.sqlite"),
                    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
                );
                conn.and_then(|mut conn| {
                    conn.busy_timeout(Duration::ZERO)?;
                    conn.transaction_with_behavior(TransactionBehavior::Immediate)?
                        .rollback()
                })
                .is_ok()
            }
            _ => peer_store::usage_accounts::UsageAccounts::source_revision(home)
                .is_ok_and(|revision| self.source_revision.as_ref() != Some(&revision)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{should_stack_execution_failure_banner, stack_execution_failure_banner};
    use crate::{AgentTurnOutcome, ForegroundTickReport, TurnEndKind, runner::FailureHoldSignal};

    fn sample_turn(
        end: TurnEndKind,
        failure_card_in_thread: bool,
        failure_hold: Option<FailureHoldSignal>,
    ) -> AgentTurnOutcome {
        AgentTurnOutcome {
            turn_id: "turn-1".into(),
            end,
            spawned_session_ids: Vec::new(),
            messaged_session_ids: Vec::new(),
            coordination_event_ids: Vec::new(),
            matter_wake_pending: false,
            matter_changes: Vec::new(),
            tool_calls: 0,
            evidenced_results: Vec::new(),
            question: None,
            failure_hold,
            failure_card_in_thread,
            delivery_commit_failed: false,
            halt_foreground: false,
        }
    }

    fn sample_report(
        bot_turns_run: usize,
        delivery_commit_failed: bool,
        last_turn: Option<AgentTurnOutcome>,
    ) -> ForegroundTickReport {
        ForegroundTickReport {
            workspace_id: "ws-1".into(),
            held_lease: true,
            inputs_consumed: 0,
            delivery_commit_failed,
            bot_turns_run,
            promoted_session_ids: Vec::new(),
            wake_turns_run: 0,
            last_turn,
            continue_user_inputs: false,
        }
    }

    #[test]
    fn failure_card_does_not_stack_the_execution_banner() {
        assert!(!stack_execution_failure_banner(true, true, true));
        assert!(!stack_execution_failure_banner(true, true, false));
        assert!(!stack_execution_failure_banner(true, false, true));
        assert!(stack_execution_failure_banner(true, false, false));
        assert!(!stack_execution_failure_banner(false, false, false));
    }

    #[test]
    fn tick_report_stacks_banner_only_when_unreached_and_without_failure_card() {
        // Failed before engine with no failure card in thread -> show top fallback banner.
        let unreached_no_card = sample_report(
            0,
            false,
            Some(sample_turn(
                TurnEndKind::Failed {
                    code: "runtime_spawn_failed".into(),
                },
                false,
                None,
            )),
        );
        assert!(should_stack_execution_failure_banner(&unreached_no_card));

        // Circuit open before engine without failure card and without thread hold -> show fallback banner.
        let circuit_no_card = sample_report(
            0,
            false,
            Some(sample_turn(TurnEndKind::CircuitOpen, false, None)),
        );
        assert!(should_stack_execution_failure_banner(&circuit_no_card));

        // Failure card already persisted in thread -> never stack top execution banner.
        let with_card = sample_report(
            0,
            false,
            Some(sample_turn(
                TurnEndKind::Failed {
                    code: "acp_permission_interrupted".into(),
                },
                true,
                None,
            )),
        );
        assert!(!should_stack_execution_failure_banner(&with_card));

        // Engine already ran a bot turn -> never stack top execution banner.
        let engine_ran = sample_report(
            1,
            false,
            Some(sample_turn(
                TurnEndKind::Failed {
                    code: "empty_model_response".into(),
                },
                false,
                None,
            )),
        );
        assert!(!should_stack_execution_failure_banner(&engine_ran));

        // Thread failure hold owns the banner -> do not stack execution banner.
        let held = sample_report(
            0,
            false,
            Some(sample_turn(
                TurnEndKind::CircuitOpen,
                false,
                Some(FailureHoldSignal::CircuitOpen {
                    open_until_ms: None,
                }),
            )),
        );
        assert!(!should_stack_execution_failure_banner(&held));

        // Commit failure uses the Commit stage banner instead.
        let commit_failed = sample_report(
            0,
            true,
            Some(sample_turn(
                TurnEndKind::Failed {
                    code: "io_error".into(),
                },
                false,
                None,
            )),
        );
        assert!(!should_stack_execution_failure_banner(&commit_failed));
    }
}
