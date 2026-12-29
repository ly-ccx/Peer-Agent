//! Never include a server-provided value or a dynamic key in diagnostics.
use super::{LocalCoreError, ProjectionSnapshot};

pub(super) fn invalid(method: &'static str, reason: &'static str) -> LocalCoreError {
    eprintln!("RPC_DECODE method={method} reason={reason}");
    LocalCoreError::Protocol {
        message: format!("failed decoding '{method}' response: {reason}"),
    }
}

pub(super) fn projection(
    read: peer_contract::ProjectionRead,
) -> Result<ProjectionSnapshot, LocalCoreError> {
    use peer_contract::ProjectionRead;
    match read {
        ProjectionRead::Invalid => Err(invalid(
            peer_contract::registry::PROJECT_BOT_READ_PROJECTION_V1,
            "invalid snapshot or replay",
        )),
        ProjectionRead::Snapshot(page) => Ok(page.into()),
        ProjectionRead::Replay(delta) => Ok(delta.projection.into()),
    }
}

pub(super) fn response<E: peer_contract::RpcEndpoint>(
    value: super::Value,
) -> Result<E::Response, LocalCoreError> {
    if E::METHOD == peer_contract::registry::WORKER_QUEUE_LIST
        && (!value["items"].is_array() || value.get("nextCursor").is_some()
            || value.get("hasMore").is_some())
    {
        return Err(invalid(E::METHOD, "incomplete queue"));
    }
    serde_json::from_value(value).map_err(|err| {
        // Serde error text may contain a secret value or a dynamic map key.
        let detail = err.to_string();
        let reason = [
            "invalid type",
            "missing field",
            "unknown variant",
            "invalid value",
            "unknown field",
            "duplicate field",
            "invalid length",
            "data did not match any variant",
        ]
        .into_iter()
        .find(|label| detail.starts_with(label))
        .unwrap_or("invalid response");
        invalid(E::METHOD, reason)
    })
}

// The registered ApprovalDecision omits these fields returned by the original
// writer. Read them only for this RPC, before serde discards unknown fields.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ApprovalFacts {
    pub approval: Option<DecisionFacts>,
    pub rule_id: Option<String>,
    pub revision: Option<u64>,
    pub scope_constraint: Option<peer_contract::vault::VaultScopeConstraint>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DecisionFacts {
    pub state: Option<String>,
    pub conversation_id: Option<String>,
    pub policy_revision: Option<peer_contract::events::WireRevision>,
    pub decided_by: Option<String>,
    pub decision_reason: Option<String>,
    pub suggested_rule_scope: Option<peer_contract::vault::VaultScopeConstraint>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn malformed_projection_never_echoes_untrusted_values() {
        let error = response::<peer_contract::registry::ProjectBotReadProjectionV1>(
            json!({"schemaVersion":"untrusted-value"}),
        )
        .and_then(projection)
        .unwrap_err();
        let LocalCoreError::Protocol { message } = error else {
            panic!("expected decode error")
        };
        assert!(message.contains("project.bot.readProjectionV1"));
        assert!(!message.contains("untrusted-value"));
    }

    #[test]
    fn malformed_bot_list_does_not_echo_the_payload() {
        let error = response::<peer_contract::registry::ProjectBotList>(json!("untrusted-value"))
            .unwrap_err();
        let LocalCoreError::Protocol { message } = error else {
            panic!("expected decode error")
        };
        assert!(message.contains("project.bot.list"));
        assert!(message.contains("invalid type"));
        assert!(!message.contains("untrusted-value"));
    }
}

#[cfg(test)]
mod approval_pairs {
    use super::response;
    use peer_contract::registry::ProjectBotDecideApproval;
    use serde_json::json;

    fn round_trip(input: impl serde::Serialize) {
        let input = json!(input);
        let typed = response::<ProjectBotDecideApproval>(input.clone()).unwrap();
        let output = json!(typed);
        assert_eq!(output, input);
    }

    #[test]
    fn pending_is_not_a_decision() {
        round_trip(json!({"ok":false,"code":"APPROVAL_COMMIT_PENDING"}));
        round_trip(json!({"ok":true,"decisionPending":true}));
    }
}
