//! Read-only diagnostic contract shared by the local Bot hosts.
use crate::now_iso;
use peer_protocol::HostSurface;
use serde::Serialize;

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
        let error_code = match code {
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
        };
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
