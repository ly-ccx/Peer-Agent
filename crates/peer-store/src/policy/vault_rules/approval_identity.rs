//! Explicit decisions only. Other users of vault_rule_operations keep their
//! own byte contracts. Always look up the original key before choosing a codec.
use super::*;
use peer_protocol::{BotAccessPolicy, JsonIdentityDomain, is_legacy_json_fingerprint};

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

enum Record {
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
            .optional()
            .map_err(read_sql_err_active)?;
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

// Successful decisions (including denials) retain the original approval
// stamp. Only a failed settlement needs additional, store-private provenance.
pub(super) const OWNER_FIELD: &str = "_approvalOwner";

#[derive(serde::Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApprovalOwner {
    workspace_id: String,
    parent_conversation_id: String,
}

impl ApprovalOwner {
    fn from_approval(row: &Value) -> Result<Self> {
        // A worker's conversationId belongs to the call. The policy stamp
        // names its registered parent. Workspace IDs may contain colons.
        let workspace = row["workspaceId"].as_str().ok_or(StoreError::OutOfScope)?;
        let (parent, revision) = row["policyRevision"]
            .as_str()
            .and_then(|s| s.strip_prefix("bot:"))
            .and_then(|s| s.strip_prefix(workspace))
            .and_then(|s| s.strip_prefix(':'))
            .and_then(|s| s.rsplit_once(':'))
            .ok_or(StoreError::OutOfScope)?;
        let number = revision.parse::<u64>().map_err(|_| StoreError::OutOfScope)?;
        if !crate::valid_id(parent, false)
            || !(1..=super::super::MAX_SAFE_INTEGER).contains(&number)
            || number.to_string() != revision
        {
            return Err(StoreError::OutOfScope.into());
        }
        Ok(Self {
            workspace_id: workspace.to_owned(),
            parent_conversation_id: parent.to_owned(),
        })
    }

    fn check_request(
        &self,
        policy: Option<&BotAccessPolicy>,
        stored: &str,
        request: &Value,
    ) -> Result<()> {
        // A registered sibling changing workspace is a different request.
        // Within the same workspace, reject a successor even on a changed input.
        if request["workspaceId"] != self.workspace_id {
            check_fingerprint(stored, request)?;
            return Err(StoreError::OutOfScope.into());
        }
        self.check(policy)?;
        check_fingerprint(stored, request)
    }

    fn check(&self, policy: Option<&BotAccessPolicy>) -> Result<()> {
        let policy = policy.ok_or(StoreError::OutOfScope)?;
        if self.workspace_id != policy.workspace_id
            || self.parent_conversation_id != policy.conversation_id
        {
            return Err(StoreError::OutOfScope.into());
        }
        Ok(())
    }
}

fn lookup_record(
    db: &Connection,
    operation: &str,
    request: &Value,
    policy: Option<&BotAccessPolicy>,
) -> Result<Record> {
    let done: Option<(String, String)> = db
        .query_row(
            "SELECT fingerprint,receipt FROM vault_rule_operations WHERE operation_id=?1",
            [operation],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(read_sql_err_active)?;
    let pending = Pending::load(db, operation)?;
    match (done, pending) {
        (Some(_), Some(_)) => Err(RuleError::OperationConflict),
        (Some((stored, raw)), None) => {
            if request["operationId"] != operation {
                return Err(RuleError::OperationConflict);
            }
            let mut result = document(&raw)?;
            let private = result.as_object_mut().and_then(|m| m.remove(OWNER_FIELD));
            let owner = match private {
                Some(raw) if raw.is_object() && result["ok"] == false => {
                    serde_json::from_value(raw).map_err(|_| StoreError::OutOfScope)?
                }
                Some(_) => return Err(StoreError::OutOfScope.into()),
                None if result.get("approval").is_some() => {
                    ApprovalOwner::from_approval(&result["approval"])?
                }
                // Old two-field failures have no retained intent. The log's
                // latest row for an approval ID does not bind this operation.
                None if result["ok"] == false => return Err(StoreError::OutOfScope.into()),
                None => return Err(RuleError::OperationConflict),
            };
            owner.check_request(policy, &stored, request)?;
            validate_result(request, &result)?;
            Ok(Record::Completed(result))
        }
        (None, Some(pending)) => {
            let owner = ApprovalOwner::from_approval(&pending.opened)?;
            owner.check_request(policy, &pending.fingerprint, request)?;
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
    policy: &BotAccessPolicy,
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
        || !matches!(
            lookup_record(tx, operation, request, Some(policy))?,
            Record::Vacant
        )
    {
        return Err(RuleError::OperationConflict);
    }
    let occupied: Option<String> = tx
        .query_row(
            "SELECT operation_id FROM vault_approval_intents WHERE approval_id=?1",
            [approval],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(key) = occupied {
        let prior = Pending::load(tx, &key)?.ok_or(RuleError::OperationConflict)?;
        ApprovalOwner::from_approval(&prior.opened)?.check(Some(policy))?;
        return Err(RuleError::OperationConflict);
    }
    crate::approvals::validate(row, Some(workspace))?;
    if !store.authoritative_approval(row)? {
        return Err(RuleError::ApprovalUnavailable);
    }
    let binding = json!({"open":row,"fingerprint":fingerprint(request)?,"operationId":operation,"workspace":workspace,"policyRevision":policy.revision});
    tx.execute(
        "INSERT INTO vault_approval_intents VALUES(?1,?2,?3,?4)",
        params![operation, approval, json_text(&binding)?, json_text(&rule)?],
    )?;
    Ok(())
}

enum ImageRevocationPrincipal {
    Bot(String),
    DeferredToReceipt,
}

fn validate_bot_workspace_id(ws: &str) -> Result<String> {
    if !crate::valid_id(ws, true) {
        return Err(RuleError::Scope);
    }
    Ok(ws.to_owned())
}

fn extract_bot_scope_id(scope: &Value) -> Result<String> {
    let obj = scope.as_object().ok_or(RuleError::Scope)?;
    if obj.get("kind").and_then(Value::as_str) != Some("bot") {
        return Err(RuleError::Scope);
    }
    let bot_id = obj
        .get("botId")
        .and_then(Value::as_str)
        .ok_or(RuleError::Scope)?;
    validate_bot_workspace_id(bot_id)
}

/// Validates all legitimate existing `image_revocation_receipt` / `remember_image_revocation`
/// payload shapes (object, 2-element RPC/Chain-C array, 3-element legacy array) and rejects
/// malformed shapes fail-closed (H6).
fn parse_image_revocation_payload_principal(payload: &Value) -> Result<ImageRevocationPrincipal> {
    match payload {
        Value::Object(map) => {
            if map.is_empty() {
                return Err(RuleError::Scope);
            }
            let ws_from_field = match map.get("workspaceId") {
                Some(v) => Some(validate_bot_workspace_id(
                    v.as_str().ok_or(RuleError::Scope)?,
                )?),
                None => None,
            };
            let ws_from_scope = match map.get("botScope") {
                Some(v) => Some(extract_bot_scope_id(v)?),
                None => None,
            };
            match (ws_from_field, ws_from_scope) {
                (Some(a), Some(b)) if a != b => Err(RuleError::OperationConflict),
                (Some(ws), _) | (_, Some(ws)) => Ok(ImageRevocationPrincipal::Bot(ws)),
                (None, None) => Ok(ImageRevocationPrincipal::DeferredToReceipt),
            }
        }
        Value::Array(arr) => {
            if arr.first().and_then(Value::as_str) != Some("revoke_image_grant") {
                return Err(RuleError::Scope);
            }
            match arr.len() {
                2 => {
                    let obj = arr[1].as_object().ok_or(RuleError::Scope)?;
                    let rule_id = obj
                        .get("ruleId")
                        .and_then(Value::as_str)
                        .filter(|s| clean(s))
                        .ok_or(RuleError::Scope)?;
                    let op_id = obj
                        .get("operationId")
                        .and_then(Value::as_str)
                        .filter(|s| clean(s))
                        .ok_or(RuleError::Scope)?;
                    let _ = (rule_id, op_id);
                    if let Some(exp) = obj.get("expectedRevision")
                        && exp.as_u64().is_none_or(|n| n == 0)
                    {
                        return Err(RuleError::Scope);
                    }
                    if let Some(ws_val) = obj.get("workspaceId") {
                        let ws =
                            validate_bot_workspace_id(ws_val.as_str().ok_or(RuleError::Scope)?)?;
                        Ok(ImageRevocationPrincipal::Bot(ws))
                    } else if let Some(scope_val) = obj.get("botScope") {
                        Ok(ImageRevocationPrincipal::Bot(extract_bot_scope_id(
                            scope_val,
                        )?))
                    } else {
                        Ok(ImageRevocationPrincipal::DeferredToReceipt)
                    }
                }
                3 => {
                    let ws = validate_bot_workspace_id(arr[1].as_str().ok_or(RuleError::Scope)?)?;
                    let grant = arr[2]
                        .as_str()
                        .filter(|s| clean(s))
                        .ok_or(RuleError::Scope)?;
                    let _ = grant;
                    Ok(ImageRevocationPrincipal::Bot(ws))
                }
                _ => Err(RuleError::Scope),
            }
        }
        _ => Err(RuleError::Scope),
    }
}

/// Extracts and cross-checks the Bot principal from a stored or to-be-stored image
/// revocation receipt against `payload_principal`. Unattributed receipts or Global
/// `botScope` receipts fail closed (H6).
fn parse_image_revocation_receipt_principal(
    value: &Value,
    payload_principal: &ImageRevocationPrincipal,
) -> Result<String> {
    let obj = value.as_object().ok_or(RuleError::Scope)?;
    let receipt_ws = if let Ok(rule) = serde_json::from_value::<VaultApprovalRule>(value.clone()) {
        match rule.bot_scope {
            VaultBotScope::Bot { bot_id } => Some(validate_bot_workspace_id(&bot_id)?),
            VaultBotScope::Global => return Err(RuleError::Scope),
        }
    } else if let Some(scope) = obj.get("botScope") {
        Some(extract_bot_scope_id(scope)?)
    } else if let Some(ws) = obj.get("workspaceId") {
        Some(validate_bot_workspace_id(
            ws.as_str().ok_or(RuleError::Scope)?,
        )?)
    } else {
        None
    };
    match (payload_principal, receipt_ws) {
        (ImageRevocationPrincipal::Bot(p), Some(r)) if p != &r => Err(RuleError::OperationConflict),
        (ImageRevocationPrincipal::Bot(p), _) => Ok(p.clone()),
        (ImageRevocationPrincipal::DeferredToReceipt, Some(r)) => Ok(r),
        (ImageRevocationPrincipal::DeferredToReceipt, None) => Err(RuleError::Scope),
    }
}

impl PolicyStore {
    /// Read the terminal and intent in one snapshot under a cross-DB `[t1, t2, t3]`
    /// joint observation bracket. The write transaction repeats admission, so a
    /// stale vacant read cannot issue a second decision.
    pub fn approval_replay(&self, operation: &str, request: &Value) -> Result<ApprovalReplay> {
        let operation = operation_key(operation)?;
        let deadline = crate::ReadDeadline::after(super::super::vault_store::VAULT_READ_TIMEOUT);
        if Instant::now() >= deadline {
            return Err(StoreError::LockBusy.into());
        }
        let _budget = crate::ReadDeadline::enter(deadline);
        let _permit = super::super::reader::reserve_receipt(&self.home)?;
        let mut target_ws = match request.get("workspaceId") {
            Some(v) if !v.is_null() => Some(
                v.as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or(StoreError::InvalidInput)?
                    .to_owned(),
            ),
            _ => None,
        };
        for attempt in 0..super::super::vault_store::MAX_JOINT_ATTEMPTS {
            let bracket = super::super::vault_store::BotAuthorityBracket::begin(
                &self.home,
                target_ws.as_deref(),
                deadline,
                attempt,
            )?;
            if bracket.is_vacuum() {
                return Ok(ApprovalReplay::Vacant);
            }
            let target_db = bracket.open_vault_read(&self.home)?;
            if !bracket.has_bot_authority() {
                return if target_db.is_some() {
                    Err(StoreError::PolicyUnavailable.into())
                } else {
                    Ok(ApprovalReplay::Vacant)
                };
            }
            let Some(vt) = target_db else {
                match bracket.finish(None, None)? {
                    super::super::vault_store::BracketFinish::Admitted => {
                        return Ok(ApprovalReplay::Vacant);
                    }
                    super::super::vault_store::BracketFinish::RetryUnrelatedWrite(_) => continue,
                }
            };
            let conn = target_conn(&bracket, &vt)?;
            let record = super::super::vault_store::with_read_deadline_ref(
                conn,
                deadline,
                RuleError::from,
                |c, hit| {
                    let tx = c
                        .unchecked_transaction()
                        .map_err(|err| read_sql_err(err, Some(hit)))?;
                    lookup_record(&tx, operation, request, bracket.target_policy())
                },
            )
            .inspect_err(|err| invalidate_target_quick_check_on_db_err(&bracket, &vt, err))?;
            let (reply, discovered_ws) = match record {
                Record::Vacant => (ApprovalReplay::Vacant, None),
                Record::Pending(pending) => {
                    let ws = pending.opened["workspaceId"]
                        .as_str()
                        .ok_or(RuleError::OperationConflict)?
                        .to_owned();
                    (ApprovalReplay::Pending, Some(ws))
                }
                Record::Completed(value) => {
                    let ws = value
                        .get("approval")
                        .and_then(|a| a.get("workspaceId"))
                        .and_then(Value::as_str)
                        .or_else(|| request.get("workspaceId").and_then(Value::as_str))
                        .map(str::to_owned);
                    (ApprovalReplay::Completed(value), ws)
                }
            };
            match bracket.finish(discovered_ws.as_deref(), Some(&vt))? {
                super::super::vault_store::BracketFinish::Admitted => return Ok(reply),
                super::super::vault_store::BracketFinish::RetryUnrelatedWrite(ws) => {
                    if target_ws.is_none() {
                        target_ws = ws.or(discovered_ws);
                    }
                    continue;
                }
            }
        }
        Err(StoreError::VersionChanged.into())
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
        let ws = request.get("workspaceId").and_then(Value::as_str);
        let mut guard = self.vault_guard()?;
        let policy = if let Some(ws) = ws {
            Some(guard.bind(ws)?)
        } else {
            if !guard.source.has_bot_authority() {
                return Err(StoreError::PolicyUnavailable.into());
            }
            None
        };
        if guard.existing.is_some()
            && let Record::Completed(prior) =
                lookup_record(guard.existing()?, operation, request, policy.as_ref())?
        {
            guard.check()?;
            return Ok(prior);
        }
        self.vault_write(guard, |tx| {
            let mut stored = std::borrow::Cow::Borrowed(value);
            let identity = match lookup_record(tx, operation, request, policy.as_ref())? {
                Record::Completed(prior) => return Ok(prior),
                Record::Pending(p) => {
                    let policy = policy.as_ref().ok_or(RuleError::ApprovalUnavailable)?;
                    check_approval_policy(&p.opened, policy, p.revision)?;
                    validate_result(request, value)?;
                    if value["ok"] == true {
                        let row = &value["approval"];
                        if p.rule.is_some()
                            || !p.matches_decision(row)
                            || !self.authoritative_approval(row)?
                        {
                            return Err(RuleError::OperationConflict);
                        }
                    } else {
                        let owner = ApprovalOwner::from_approval(&p.opened)?;
                        stored.to_mut()[OWNER_FIELD] = json!(owner);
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
            receipt(tx, operation, &identity, stored.as_ref())?;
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
        let payload_principal = parse_image_revocation_payload_principal(payload)?;
        let deadline = crate::ReadDeadline::after(super::super::vault_store::VAULT_READ_TIMEOUT);
        if Instant::now() >= deadline {
            return Err(StoreError::LockBusy.into());
        }
        let _budget = crate::ReadDeadline::enter(deadline);
        let _permit = super::super::reader::reserve_receipt(&self.home)?;
        let digest = hash(payload)?;
        let mut target_ws = match &payload_principal {
            ImageRevocationPrincipal::Bot(ws) => Some(ws.clone()),
            ImageRevocationPrincipal::DeferredToReceipt => None,
        };
        for attempt in 0..super::super::vault_store::MAX_JOINT_ATTEMPTS {
            let bracket = super::super::vault_store::BotAuthorityBracket::begin(
                &self.home,
                target_ws.as_deref(),
                deadline,
                attempt,
            )?;
            if bracket.is_vacuum() {
                return Ok(None);
            }
            let target_db = bracket.open_vault_read(&self.home)?;
            if !bracket.has_bot_authority() {
                return if target_db.is_some() {
                    Err(StoreError::PolicyUnavailable.into())
                } else {
                    Ok(None)
                };
            }
            let Some(vt) = target_db else {
                match bracket.finish(None, None)? {
                    super::super::vault_store::BracketFinish::Admitted => return Ok(None),
                    super::super::vault_store::BracketFinish::RetryUnrelatedWrite(_) => continue,
                }
            };
            let conn = target_conn(&bracket, &vt)?;
            let found = super::super::vault_store::with_read_deadline_ref(
                conn,
                deadline,
                RuleError::from,
                |c, hit| {
                    let tx = c
                        .unchecked_transaction()
                        .map_err(|err| read_sql_err(err, Some(hit)))?;
                    replay_with_deadline(&tx, operation, &digest, Some(hit))
                },
            )
            .inspect_err(|err| invalidate_target_quick_check_on_db_err(&bracket, &vt, err))?;
            let discovered_ws = match &found {
                Some(val) => Some(parse_image_revocation_receipt_principal(
                    val,
                    &payload_principal,
                )?),
                None => None,
            };
            match bracket.finish(discovered_ws.as_deref(), Some(&vt))? {
                super::super::vault_store::BracketFinish::Admitted => return Ok(found),
                super::super::vault_store::BracketFinish::RetryUnrelatedWrite(ws) => {
                    if target_ws.is_none() {
                        target_ws = ws.or(discovered_ws);
                    }
                    continue;
                }
            }
        }
        Err(StoreError::VersionChanged.into())
    }

    pub fn remember_image_revocation(
        &self,
        operation: &str,
        payload: &Value,
        value: &Value,
    ) -> Result<Value> {
        let operation = operation_key(operation)?;
        let payload_principal = parse_image_revocation_payload_principal(payload)?;
        let bot_id = parse_image_revocation_receipt_principal(value, &payload_principal)?;
        let mut guard = self.vault_guard()?;
        guard.bind(&bot_id)?;
        let identity = hash(payload)?;
        if guard.existing.is_some()
            && let Some(prior) = replay(guard.existing()?, operation, &identity)?
        {
            parse_image_revocation_receipt_principal(&prior, &payload_principal).and_then(
                |id| {
                    if id == bot_id {
                        Ok(())
                    } else {
                        Err(RuleError::OperationConflict)
                    }
                },
            )?;
            guard.check()?;
            return Ok(prior);
        }
        self.vault_write(guard, |tx| {
            if let Some(prior) = replay(tx, operation, &identity)? {
                return Ok(prior);
            }
            receipt(tx, operation, &identity, value)?;
            Ok(value.clone())
        })
    }
}
