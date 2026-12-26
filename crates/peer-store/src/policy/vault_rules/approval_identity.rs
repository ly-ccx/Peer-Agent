//! Explicit decisions only. Other users of vault_rule_operations keep their
//! own byte contracts. Always look up the original key before choosing a codec.
use super::*;
use peer_protocol::{JsonIdentityDomain, is_legacy_json_fingerprint};

pub enum ApprovalReplay {
    Vacant,
    Pending,
    Completed(Value),
}

pub(super) struct Pending {
    pub fingerprint: String,
    pub opened: Value,
    pub revision: u64,
    pub rule: Option<VaultApprovalRule>,
}

pub(super) enum Record {
    Vacant,
    Pending(Box<Pending>),
    Completed(Value),
}

pub(super) fn document(raw: &str) -> Result<Value> {
    peer_protocol::decode_operation_json(raw.as_bytes(), raw.len())
        .map_err(|_| RuleError::OperationConflict)
}

pub(super) fn fingerprint(request: &Value) -> Result<String> {
    JsonIdentityDomain::VaultApproval
        .fingerprint(request.clone())
        .map_err(|_| StoreError::PolicyUnavailable.into())
}

fn check_fingerprint(stored: &str, request: &Value) -> Result<()> {
    let expected = if is_legacy_json_fingerprint(stored) {
        hash(request)?
    } else {
        fingerprint(request)?
    };
    if stored != expected {
        return Err(RuleError::OperationConflict);
    }
    Ok(())
}

impl Pending {
    pub(super) fn load(db: &Connection, operation: &str) -> Result<Option<Self>> {
        let raw: Option<(String, String, String)> = db
            .query_row(
                "SELECT approval_id,binding,rule FROM vault_approval_intents WHERE operation_id=?1",
                [operation],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((approval, binding, rule)) = raw else {
            return Ok(None);
        };
        let binding = document(&binding)?;
        let opened = &binding["open"];
        let workspace = binding["workspace"]
            .as_str()
            .ok_or(RuleError::OperationConflict)?;
        let revision = binding["policyRevision"]
            .as_u64()
            .ok_or(RuleError::OperationConflict)?;
        let fingerprint = binding["fingerprint"]
            .as_str()
            .ok_or(RuleError::OperationConflict)?;
        if binding["operationId"] != operation
            || opened["workspaceId"] != workspace
            || opened["approvalId"] != approval
            || binding.as_object().is_none_or(|b| b.len() != 5)
            || !(is_legacy_json_fingerprint(fingerprint)
                || JsonIdentityDomain::VaultApproval.recognizes(fingerprint))
        {
            return Err(RuleError::OperationConflict);
        }
        crate::approvals::validate(opened, Some(workspace))?;
        let raw = document(&rule)?;
        let rule: Option<VaultApprovalRule> =
            serde_json::from_value(raw.clone()).map_err(|_| RuleError::OperationConflict)?;
        if let Some(r) = &rule {
            let capability = opened["capabilityId"]
                .as_str()
                .ok_or(RuleError::OperationConflict)?;
            if raw != json!(r)
                || uuid::Uuid::parse_str(&r.id).is_err()
                || chrono::DateTime::parse_from_rfc3339(&r.created_at).is_err()
                || r.revision != 1
                || r.revoked_at.is_some()
                || r.match_count != 0
                || r.last_matched_at.is_some()
                || r.source
                    != (VaultRuleSource::Approval {
                        approval_id: approval,
                    })
                || r.bot_scope
                    != (VaultBotScope::Bot {
                        bot_id: workspace.to_owned(),
                    })
                || r.decision != VaultRuleDecision::AllowAlways
                || r.capability != rule_capability(capability)
                || !(persistent_capability(capability) || ordinary_write(capability))
                || opened["state"] != "open"
                || !crate::ApprovalStore::is_project_turn(opened)
                || !opened["allowedDecisions"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|d| d == "allow_always"))
                || opened["suggestedRuleScope"] != json!(&r.scope_constraint)
            {
                return Err(RuleError::OperationConflict);
            }
        }
        Ok(Some(Self {
            fingerprint: fingerprint.into(),
            opened: opened.clone(),
            revision,
            rule,
        }))
    }

    pub(super) fn matches_decision(&self, row: &Value) -> bool {
        let mut expected = self.opened.clone();
        for field in ["state", "decidedAt", "decidedBy", "decisionReason"] {
            if let Some(v) = row.get(field) {
                expected[field] = v.clone();
            }
        }
        expected == *row && row["decidedAt"].is_string() && row["decidedBy"].is_string()
    }
}

fn validate_result(request: &Value, result: &Value) -> Result<()> {
    let fields = result.as_object().ok_or(RuleError::OperationConflict)?;
    if fields.len() == 2
        && result["ok"] == false
        && result["code"].as_str().is_some_and(|code| !code.is_empty())
    {
        return Ok(());
    }
    let row = &result["approval"];
    let workspace = request["workspaceId"]
        .as_str()
        .ok_or(RuleError::OperationConflict)?;
    let persistent = request["decision"] == "allow_always";
    let unexpected = fields.keys().any(|key| match key.as_str() {
        "ok" | "approval" => false,
        "ruleId" | "revision" | "scopeConstraint" => !persistent,
        "remoteDecision" | "resumed" => persistent,
        _ => true,
    });
    if unexpected
        || result["ok"] != true
        || result
            .get("remoteDecision")
            .is_some_and(|facts| Some(facts) != request.get("remoteDecision"))
        || (request["decision"] != "allow_always"
            && (row["decisionReason"] == "local_user_allowed_always"
                || result.get("ruleId").is_some()))
        || row["approvalId"] != request["approvalId"]
        || !row["decidedAt"].is_string()
        || !row["decidedBy"].is_string()
        || !matches!(
            row["state"].as_str(),
            Some("approved" | "denied" | "expired" | "cancelled" | "stale")
        )
        || (row["state"] == "approved"
            && (!matches!(
                request["decision"].as_str(),
                Some("allow_once" | "allow_always")
            ) || row["decidedBy"] != "local_ui"))
    {
        return Err(RuleError::OperationConflict);
    }
    crate::approvals::validate(row, Some(workspace))?;
    if request["decision"] == "allow_always"
        && (row["state"] != "approved"
            || row["decisionReason"] != "local_user_allowed_always"
            || result["ruleId"]
                .as_str()
                .is_none_or(|id| uuid::Uuid::parse_str(id).is_err())
            || result["revision"] != 1
            || !result["scopeConstraint"].is_object()
            || result["scopeConstraint"] != row["suggestedRuleScope"])
    {
        return Err(RuleError::OperationConflict);
    }
    Ok(())
}

pub(super) fn lookup_record(db: &Connection, operation: &str, request: &Value) -> Result<Record> {
    let done: Option<(String, String)> = db
        .query_row(
            "SELECT fingerprint,receipt FROM vault_rule_operations WHERE operation_id=?1",
            [operation],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let pending = Pending::load(db, operation)?;
    match (done, pending) {
        (Some(_), Some(_)) => Err(RuleError::OperationConflict),
        (Some((stored, raw)), None) => {
            if request["operationId"] != operation {
                return Err(RuleError::OperationConflict);
            }
            check_fingerprint(&stored, request)?;
            let result = document(&raw)?;
            validate_result(request, &result)?;
            Ok(Record::Completed(result))
        }
        (None, Some(pending)) => {
            check_fingerprint(&pending.fingerprint, request)?;
            if pending.opened["approvalId"] != request["approvalId"]
                || pending.opened["workspaceId"] != request["workspaceId"]
                || request["operationId"] != operation
                || pending.rule.is_some() != (request["decision"] == "allow_always")
            {
                return Err(RuleError::OperationConflict);
            }
            Ok(Record::Pending(Box::new(pending)))
        }
        (None, None) => Ok(Record::Vacant),
    }
}

pub(super) fn prepare(
    store: &PolicyStore,
    tx: &Transaction<'_>,
    operation: &str,
    request: &Value,
    row: &Value,
    revision: u64,
    rule: Option<&VaultApprovalRule>,
) -> Result<()> {
    let approval = row["approvalId"]
        .as_str()
        .ok_or(RuleError::ApprovalUnavailable)?;
    let workspace = row["workspaceId"]
        .as_str()
        .ok_or(RuleError::ApprovalUnavailable)?;
    if request["operationId"] != operation
        || request["approvalId"] != approval
        || request["workspaceId"] != workspace
        || !matches!(
            request["decision"].as_str(),
            Some("allow_always" | "allow_once" | "deny")
        )
        || (request["decision"] == "allow_always") != rule.is_some()
        || !matches!(lookup_record(tx, operation, request)?, Record::Vacant)
        || tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM vault_approval_intents WHERE approval_id=?1)",
            [approval],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(RuleError::OperationConflict);
    }
    crate::approvals::validate(row, Some(workspace))?;
    if !store.authoritative_approval(row)? {
        return Err(RuleError::ApprovalUnavailable);
    }
    let binding = json!({"open":row,"fingerprint":fingerprint(request)?,"operationId":operation,"workspace":workspace,"policyRevision":revision});
    tx.execute(
        "INSERT INTO vault_approval_intents VALUES(?1,?2,?3,?4)",
        params![operation, approval, json_text(&binding)?, json_text(&rule)?],
    )?;
    Ok(())
}

impl PolicyStore {
    /// Read the terminal and intent in one snapshot. The write transaction
    /// repeats admission, so a stale vacant read cannot issue a second decision.
    pub fn approval_replay(&self, operation: &str, request: &Value) -> Result<ApprovalReplay> {
        let operation = operation_key(operation)?;
        let Some(mut db) = super::super::vault_store::open_vault_read(&self.home)? else {
            return Ok(ApprovalReplay::Vacant);
        };
        let tx = db.transaction()?;
        Ok(match lookup_record(&tx, operation, request)? {
            Record::Vacant => ApprovalReplay::Vacant,
            Record::Pending(_) => ApprovalReplay::Pending,
            Record::Completed(value) => ApprovalReplay::Completed(value),
        })
    }

    pub fn vault_approval_receipt(
        &self,
        operation: &str,
        request: &Value,
    ) -> Result<Option<Value>> {
        Ok(match self.approval_replay(operation, request)? {
            ApprovalReplay::Completed(value) => Some(value),
            _ => None,
        })
    }

    pub fn vault_approval_pending(&self, operation: &str, request: &Value) -> Result<bool> {
        Ok(matches!(
            self.approval_replay(operation, request)?,
            ApprovalReplay::Pending
        ))
    }

    pub fn remember_approval_result(
        &self,
        operation: &str,
        request: &Value,
        value: &Value,
    ) -> Result<Value> {
        let operation = operation_key(operation)?;
        self.vault_write(|tx| {
            let identity = match lookup_record(tx, operation, request)? {
                Record::Completed(prior) => return Ok(prior),
                Record::Pending(p) => {
                    validate_result(request, value)?;
                    if value["ok"] == true {
                        let row = &value["approval"];
                        if p.rule.is_some()
                            || !p.matches_decision(row)
                            || !self.authoritative_approval(row)?
                        {
                            return Err(RuleError::OperationConflict);
                        }
                    }
                    p.fingerprint
                }
                // The standalone checkpoint API predates explicit decisions.
                // A bound request may never manufacture its own missing intent.
                Record::Vacant
                    if request.get("operationId").is_none() && value.get("approval").is_none() =>
                {
                    fingerprint(request)?
                }
                Record::Vacant => return Err(RuleError::OperationConflict),
            };
            receipt(tx, operation, &identity, value)?;
            tx.execute(
                "DELETE FROM vault_approval_intents WHERE operation_id=?1",
                [operation],
            )?;
            Ok(value.clone())
        })
    }

    pub(super) fn authoritative_approval(&self, row: &Value) -> Result<bool> {
        let id = row["approvalId"]
            .as_str()
            .ok_or(RuleError::ApprovalUnavailable)?;
        let workspace = row["workspaceId"]
            .as_str()
            .ok_or(RuleError::ApprovalUnavailable)?;
        Ok(crate::ApprovalStore::new(&self.home)
            .find_project_approval(workspace, id)?
            .as_ref()
            == Some(row))
    }

    // Image revocation shares the table, never the approval comparison domain.
    pub fn image_revocation_receipt(
        &self,
        operation: &str,
        payload: &Value,
    ) -> Result<Option<Value>> {
        let operation = operation_key(operation)?;
        let Some(db) = super::super::vault_store::open_vault_read(&self.home)? else {
            return Ok(None);
        };
        let tx = db.unchecked_transaction()?;
        replay(&tx, operation, &hash(payload)?)
    }

    pub fn remember_image_revocation(
        &self,
        operation: &str,
        payload: &Value,
        value: &Value,
    ) -> Result<Value> {
        let operation = operation_key(operation)?;
        self.vault_write(|tx| {
            let identity = hash(payload)?;
            if let Some(prior) = replay(tx, operation, &identity)? {
                return Ok(prior);
            }
            receipt(tx, operation, &identity, value)?;
            Ok(value.clone())
        })
    }
}
