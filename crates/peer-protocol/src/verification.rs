/// Stable wire codes. Other gate reasons continue to round-trip in DeterministicGate.
pub mod worktree_gate {
    pub const NO_CODE_CHANGES: &str = "no_code_changes";
    pub const DIRTY_WORKTREE: &str = "dirty_worktree";
    pub const INVALID_BINDING: &str = "invalid_worktree_binding";
    pub const INVALID_COMMIT: &str = "invalid_or_dirty_commit";
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ExecutionStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum DeliveryValidity {
    Valid,
    Incomplete,
    ErrorStubRejected,
    Missing,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeterministicGate {
    Pending,
    Passed,
    Blocked { codes: Vec<String> },
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum SemanticVerification {
    Passed,
    Rejected {
        failed_criteria: Vec<String>,
        missing_evidence: Vec<String>,
        summary: String,
        risks: Vec<String>,
    },
    InfraUnavailable {
        stage: String,
        error_code: String,
        retryable: bool,
        sanitized_detail: String,
    },
    Skipped {
        reason: String,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct VerificationV2 {
    pub revision: String,
    pub execution_status: ExecutionStatus,
    pub delivery_validity: DeliveryValidity,
    pub deterministic_gate: DeterministicGate,
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    pub semantic_verification: Option<SemanticVerification>,
}
impl VerificationV2 {
    pub fn allows_write(&self, revision: &str) -> bool {
        !revision.is_empty()
            && self.revision == revision
            && self.execution_status == ExecutionStatus::Completed
            && self.delivery_validity == DeliveryValidity::Valid
            && self.deterministic_gate == DeterministicGate::Passed
            && self.semantic_verification == Some(SemanticVerification::Passed)
    }
}
#[test]
fn required_nullable_verdict() {
    let mut wire = serde_json::json!({"revision":"r","execution_status":"completed","delivery_validity":"valid","deterministic_gate":{"state":"passed"},"semantic_verification":null});
    let mut record: VerificationV2 = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&record).unwrap(), wire);
    assert!(!record.allows_write("r"));
    record.semantic_verification = Some(SemanticVerification::Passed);
    assert!(record.allows_write("r"));
    assert!(!record.allows_write("old"));
    wire.as_object_mut()
        .unwrap()
        .remove("semantic_verification");
    assert!(serde_json::from_value::<VerificationV2>(wire).is_err());
}

#[test]
fn blocked_worktree_gate_roundtrips_legacy_and_current_codes() {
    use worktree_gate::*;
    for code in [
        NO_CODE_CHANGES,
        DIRTY_WORKTREE,
        INVALID_BINDING,
        INVALID_COMMIT,
    ] {
        let wire = serde_json::json!({"state":"blocked","codes":[code]});
        let gate: DeterministicGate = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(gate).unwrap(), wire);
    }
}
