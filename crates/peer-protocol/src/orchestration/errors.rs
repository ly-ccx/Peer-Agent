use serde_json::{Value, json};
pub const ERROR_CODES: &[&str] = &[
    "INVALID_INPUT",
    "LEASE_CONTENTION",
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
        "PROFILE_SELECTION_REQUIRED" => "INVALID_INPUT",
        "PROFILE_UNAVAILABLE" | "PROFILE_NOT_READY" => "SOURCE_UNAVAILABLE",
        "PROFILE_NOT_FOUND" => "NOT_FOUND",
        "ROSTER_REVISION_CONFLICT" | "REGISTRATION_CONFLICT" => "VERSION_CONFLICT",
        "ROSTER_EDIT_DISABLED" | "ROSTER_RESTRICTED" => "PERMISSION_DENIED",
        "ROSTER_MODEL_INVALID" | "ROSTER_INVALID" => "INVALID_INPUT",
        "NO_ACTIVE_EXECUTION"
        | "MATTER_CLOSED"
        | "MATTER_NOT_DELIVERED"
        | "MATTER_NOT_WAITING_EXTERNALLY"
        | "MATTER_TARGET_FROZEN"
        | "MATTER_EVIDENCE_REQUIRED"
        | "SETTLEMENT_PENDING"
        | "SESSION_ALREADY_CLAIMED"
        | "SESSION_NOT_SETTLED"
        | "EXECUTION_CONFLICT"
        | "DECISION_PENDING"
        | "STALE_CANDIDATE"
        | "CANDIDATE_HEAD_DRIFTED"
        | "BRIEF_REVISION_MISMATCH"
        | "HANDOFF_BLOCKED_ACTIVE_RUN"
        | "HANDOFF_BLOCKED_UNKNOWN_OUTCOME"
        | "HANDOFF_BLOCKED_WORKTREE_UNSETTLED"
        | "REVISION_CONFLICT"
        | "HANDOFF_PREVIEW_STALE"
        | "DECISION_CLOSED"
        | "MATTER_CLOSING_BLOCKED"
        | "UNCOMMITTED_WORKTREE_CHANGES" => "VERSION_CONFLICT",
        "DISPATCH_OUTCOME_UNKNOWN" | "execution_outcome_unknown" => "OUTCOME_UNKNOWN",
        "HANDOFF_SOURCE_UNAVAILABLE" | "HANDOFF_INSTRUCTION_UNAVAILABLE" => "SOURCE_UNAVAILABLE",
        "GROUP_TURN_IN_FLIGHT" | "GROUP_ALREADY_EXISTS" | "STALE_CURSOR" => "VERSION_CONFLICT",
        "OPERATION_ID_CONFLICT" | "OPERATION_CONFLICT" => "IDEMPOTENCY_CONFLICT",
        "RUN_CLOSED" | "BUS_REPLY_CLOSED" | "BUS_ALREADY_REPLIED" => "ALREADY_TERMINAL",
        "UNSUPPORTED_SCHEMA" | "MATTER_SCHEMA_UNSUPPORTED" => "UNSUPPORTED_VERSION",
        "WORKSPACE_AMBIGUOUS" => "AMBIGUOUS_SELECTOR",
        "USE_CANCEL"
        | "USE_RUNTIME_HANDOFF"
        | "HANDOFF_RUNTIME_UNCHANGED"
        | "NO_CHANGE"
        | "INVALID_ARGUMENTS"
        | "INVALID_CURSOR"
        | "INVALID_WORKSPACE"
        | "WORKSPACE_REQUIRED"
        | "BUS_INVALID_REQUEST"
        | "BUS_INVALID"
        | "INVALID_ARGUMENT"
        | "INVALID_PARAMS" => "INVALID_INPUT",
        "HOST_UNAVAILABLE" | "RPC_DISCONNECTED" => "DAEMON_UNAVAILABLE",
        "BUS_RATE_LIMITED" => "RATE_LIMITED",
        "BUS_NOT_RECIPIENT"
        | "HOST_OFFLINE"
        | "MATTER_CANCEL_REQUIRES_USER"
        | "CROSS_MATTER_FORBIDDEN"
        | "MAIN_BOT_REVIEW_REQUIRED"
        | "LEASE_REQUIRED"
        | "BUS_MUTED"
        | "LEASE_HELD_BY_OTHER"
        | "BUS_FORBIDDEN"
        | "AUTH_FAILED"
        | "TOOL_NOT_ALLOWED"
        | "HOST_DENIED"
        | "POLICY_BLOCKED"
        | "RESOURCE_DENIED"
        | "SCOPE_REVOKED"
        | "APPROVAL_REQUIRED"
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
        _ if cause == "PROFILE_SELECTION_REQUIRED" => {
            "有多名可派成员，请主 Bot 根据任务指定一名。尚未派发。"
        }
        _ if cause == "PROFILE_NOT_READY" => "指定档位的引擎或模型未就绪，请检查登录和配置。",
        _ if cause == "PROFILE_NOT_FOUND" => "此 Bot 的点名册中没有该档位。",
        _ if cause == "ROSTER_EDIT_DISABLED" => crate::subagent_roster::EDIT_DISABLED,
        _ if cause == "MATTER_CLOSED" => "This matter is closed and cannot be updated.",
        _ if cause == "NO_ACTIVE_EXECUTION" => "No active execution exists for this matter.",
        _ if cause == "UNCOMMITTED_WORKTREE_CHANGES" => {
            "The isolated code_patch worktree has uncommitted changes. Run `peer matter commit --all --message \"<summary>\" --json` before calling `peer matter submit`, or pass `--allow-uncommitted`."
        }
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
                        "GROUP_ALREADY_EXISTS"
                            | "GROUP_TURN_IN_FLIGHT"
                            | "STALE_CURSOR"
                            | "OPERATION_ID_CONFLICT"
                            | "REVISION_CONFLICT"
                            | "NO_ACTIVE_EXECUTION"
                            | "MATTER_CLOSED"
                            | "UNCOMMITTED_WORKTREE_CHANGES"
                            | "runtime_worker_permission_unverified"
                    ) && normalize(original) == cause
                })
                .unwrap_or(cause);
            let mut v = failure(original);
            super::group::copy_details(original, &raw["details"], &mut v["details"]);
            v.as_object_mut().unwrap().remove("version");
            v["schemaVersion"] = 1.into();
            for k in [
                "tool",
                "stage",
                "field",
                "reason",
                "expected",
                "actual",
                "hint",
                "example",
                "effect",
                "currentVersion",
                "currentMatterVersion",
                "handle",
                "briefRevision",
                "retryAfterMs",
                "operationId",
                "causeCode",
                "profileId",
                "availableProfileIds",
                "retryable",
                "status",
                "queued",
            ] {
                if let Some(value) = raw["details"].get(k).or_else(|| raw.get(k)) {
                    v["details"][k] = value.clone();
                }
            }
            if let Some(
                code @ ("PROFILE_SELECTION_REQUIRED"
                | "PROFILE_NOT_FOUND"
                | "PROFILE_NOT_READY"
                | "ROSTER_EDIT_DISABLED"),
            ) = v["details"]["causeCode"].as_str()
            {
                let base = failure(code);
                v["code"] = base["code"].clone();
                v["message"] = base["message"].clone();
                v["retryable"] = json!(v["details"]["retryable"] == true);
            }
            if let Some(r) = raw["revision"].as_u64() {
                v["details"]["currentVersion"] = r.into();
            }
            if let Some(op) = operation {
                v["details"]["operationId"] = op.into();
            }
            let exit = ControlExit::for_code(v["code"].as_str().unwrap_or("INTERNAL"));
            (v, exit)
        }
    }
}

#[test]
fn control_preconditions_preserve_causes_and_exit_codes() {
    for (cause, code, exit) in [
        ("NO_ACTIVE_EXECUTION", "VERSION_CONFLICT", 3),
        ("MATTER_CLOSED", "VERSION_CONFLICT", 3),
        ("REVISION_CONFLICT", "VERSION_CONFLICT", 3),
        ("RUN_CLOSED", "ALREADY_TERMINAL", 3),
        ("ALREADY_TERMINAL", "ALREADY_TERMINAL", 3),
        ("WORKTREE_FENCED", "WORKTREE_FENCED", 3),
        ("HANDOFF_BLOCKED_ACTIVE_RUN", "VERSION_CONFLICT", 3),
        ("HANDOFF_BLOCKED_WORKTREE_UNSETTLED", "VERSION_CONFLICT", 3),
        ("HANDOFF_BLOCKED_UNKNOWN_OUTCOME", "VERSION_CONFLICT", 3),
        ("DECISION_PENDING", "VERSION_CONFLICT", 3),
        ("USE_CANCEL", "INVALID_INPUT", 2),
        ("LEASE_HELD_BY_OTHER", "PERMISSION_DENIED", 4),
        ("UNRECOGNIZED_CAUSE", "INTERNAL", 1),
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

#[test]
fn unnamed_dispatch_returns_eligible_ids_without_an_automatic_retry() {
    let (error, _) = envelope(
        Err(json!({
            "code": "PROFILE_UNAVAILABLE",
            "details": {
                "causeCode":"PROFILE_SELECTION_REQUIRED",
                "availableProfileIds":["one", "two"],
                "retryable":false, "effect":"not_dispatched",
                "internal":"do not forward"
            }
        })),
        Some("dispatch"),
    );
    assert_eq!(error["code"], "INVALID_INPUT");
    assert_eq!(error["retryable"], false);
    assert_eq!(error["details"]["causeCode"], "PROFILE_SELECTION_REQUIRED");
    assert_eq!(
        error["details"]["availableProfileIds"],
        json!(["one", "two"])
    );
    assert_eq!(error["details"]["effect"], "not_dispatched");
    assert!(error["details"].get("internal").is_none());
}
