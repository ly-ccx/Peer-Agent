use serde_json::{Value, json};
pub const ERROR_CODES: &[&str] = &[
    "INVALID_INPUT",
    "AMBIGUOUS_SELECTOR",
    "NOT_FOUND",
    "VERSION_CONFLICT",
    "IDEMPOTENCY_CONFLICT",
    "WORKTREE_FENCED",
    "ALREADY_TERMINAL",
    "PERMISSION_DENIED",
    "DAEMON_REQUIRED",
    "DAEMON_UNAVAILABLE",
    "RPC_TIMEOUT",
    "SOURCE_UNAVAILABLE",
    "UNSUPPORTED_VERSION",
    "UNSUPPORTED_METHOD",
    "RATE_LIMITED",
    "OUTCOME_UNKNOWN",
    "INTERNAL",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ControlExit {
    Success = 0,
    Failure = 1,
    Invalid = 2,
    Conflict = 3,
    Denied = 4,
    Daemon = 5,
}
impl ControlExit {
    pub fn for_code(code: &str) -> Self {
        match code {
            "INVALID_INPUT" | "AMBIGUOUS_SELECTOR" => Self::Invalid,
            "VERSION_CONFLICT"
            | "IDEMPOTENCY_CONFLICT"
            | "WORKTREE_FENCED"
            | "ALREADY_TERMINAL" => Self::Conflict,
            "PERMISSION_DENIED" => Self::Denied,
            "DAEMON_REQUIRED" | "DAEMON_UNAVAILABLE" | "RPC_TIMEOUT" => Self::Daemon,
            _ => Self::Failure,
        }
    }
}
pub fn normalize(cause: &str) -> &str {
    match cause {
        "NO_ACTIVE_EXECUTION"
        | "REVISION_CONFLICT"
        | "HANDOFF_PREVIEW_STALE"
        | "DECISION_CLOSED"
        | "MATTER_CLOSING_BLOCKED" => "VERSION_CONFLICT",
        "OPERATION_CONFLICT" => "IDEMPOTENCY_CONFLICT",
        "RUN_CLOSED" | "BUS_REPLY_CLOSED" | "BUS_ALREADY_REPLIED" => "ALREADY_TERMINAL",
        "UNSUPPORTED_SCHEMA" | "MATTER_SCHEMA_UNSUPPORTED" => "UNSUPPORTED_VERSION",
        "WORKSPACE_AMBIGUOUS" => "AMBIGUOUS_SELECTOR",
        "INVALID_CURSOR"
        | "INVALID_WORKSPACE"
        | "WORKSPACE_REQUIRED"
        | "BUS_INVALID_REQUEST"
        | "BUS_INVALID"
        | "INVALID_ARGUMENT"
        | "INVALID_PARAMS" => "INVALID_INPUT",
        "RPC_DISCONNECTED" => "DAEMON_UNAVAILABLE",
        "BUS_RATE_LIMITED" => "RATE_LIMITED",
        "BUS_NOT_RECIPIENT"
        | "HOST_OFFLINE"
        | "LEASE_REQUIRED"
        | "BUS_MUTED"
        | "LEASE_HELD_BY_OTHER"
        | "BUS_FORBIDDEN"
        | "AUTH_FAILED"
        | "FORBIDDEN"
        | "runtime_worker_permission_unverified"
        | "runtime_scope_mismatch"
        | "PERMISSION_REQUIRED" => "PERMISSION_DENIED",
        "BUS_DELIVERY_NOT_FOUND" | "BUS_BOT_UNAVAILABLE" | "BUS_NOT_FOUND" => "NOT_FOUND",
        c if ERROR_CODES.contains(&c) => c,
        _ => "INTERNAL",
    }
}
pub fn failure(cause: &str) -> Value {
    let code = normalize(cause);
    let message = match code {
        _ if cause == "NO_ACTIVE_EXECUTION" => "No active execution exists for this matter.",
        _ if cause == "runtime_worker_permission_unverified" => {
            "The runtime could not verify worker permissions."
        }
        "VERSION_CONFLICT" => "Version changed. Read the object again.",
        "IDEMPOTENCY_CONFLICT" => "The operation key belongs to another request.",
        "OUTCOME_UNKNOWN" => "Verify the original operation before continuing.",
        "DAEMON_REQUIRED" | "DAEMON_UNAVAILABLE" => "Connect to the running local daemon.",
        "PERMISSION_DENIED" => "Access denied for this principal.",
        "RPC_TIMEOUT" => "Timed out. Check the original operation key.",
        "UNSUPPORTED_METHOD" => "This command is not mounted.",
        "INVALID_INPUT" => "Invalid arguments. See peer agent-context --json.",
        _ => code,
    };
    json!({"ok":false,"version":1,"code":code,"message":message,"retryable":matches!(code,"DAEMON_UNAVAILABLE"|"RATE_LIMITED"|"RPC_TIMEOUT"),"details":{"causeCode":cause}})
}
pub fn envelope(result: Result<Value, Value>, operation: Option<&str>) -> (Value, ControlExit) {
    match result {
        Ok(data) => (
            json!({"ok":true,"schemaVersion":1,"data":data}),
            ControlExit::Success,
        ),
        Err(raw) => {
            let cause = if raw["rpcCode"] == -32601 && raw["code"] == "RPC_ERROR" {
                "UNSUPPORTED_METHOD"
            } else {
                raw["code"].as_str().unwrap_or("INTERNAL")
            };
            let original = raw["details"]["causeCode"]
                .as_str()
                .filter(|original| {
                    matches!(
                        *original,
                        "NO_ACTIVE_EXECUTION" | "runtime_worker_permission_unverified"
                    ) && normalize(original) == cause
                })
                .unwrap_or(cause);
            let mut v = failure(original);
            v.as_object_mut().unwrap().remove("version");
            v["schemaVersion"] = 1.into();
            for k in [
                "currentVersion",
                "currentMatterVersion",
                "handle",
                "briefRevision",
                "retryAfterMs",
                "operationId",
                "causeCode",
                "status",
            ] {
                if let Some(value) = raw["details"].get(k).or_else(|| raw.get(k)) {
                    v["details"][k] = value.clone();
                }
            }
            if let Some(r) = raw["revision"].as_u64() {
                v["details"]["currentVersion"] = r.into();
            }
            if let Some(op) = operation {
                v["details"]["operationId"] = op.into();
            }
            (v, ControlExit::for_code(normalize(cause)))
        }
    }
}

#[test]
fn control_preconditions_preserve_causes_and_exit_codes() {
    for (cause, code, exit) in [
        ("NO_ACTIVE_EXECUTION", "VERSION_CONFLICT", 3),
        (
            "runtime_worker_permission_unverified",
            "PERMISSION_DENIED",
            4,
        ),
    ] {
        let (v, status) = envelope(Err(failure(cause)), None);
        assert_eq!(v["message"], failure(cause)["message"]);
        assert_eq!(v["code"], code);
        assert_eq!(v["details"]["causeCode"], cause);
        assert_eq!(status as u8, exit);
    }
}
