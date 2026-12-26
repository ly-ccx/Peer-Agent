//! A receipt belongs to one method, target and operation. The request
//! representation changes only for a previously unseen key, under the writer.
use super::*;
use peer_protocol::{JsonIdentityDomain, is_legacy_json_fingerprint};
use serde::Serialize;

pub(super) struct Operation<'a> {
    pub(super) key: String,
    method: &'a str,
    target: &'a str,
    payload: Value,
}

impl<'a> Operation<'a> {
    pub(super) fn new(
        method: &'a str,
        target: &'a str,
        id: &str,
        payload: &impl Serialize,
    ) -> Result<Self> {
        if !is_valid_input_id(id) {
            return Err(invalid());
        }
        Ok(Self {
            key: sha256_json(&json!([method, target, id])),
            method,
            target,
            payload: serde_json::to_value(payload).map_err(|_| invalid())?,
        })
    }

    pub(super) fn fingerprint(&self) -> Result<String> {
        JsonIdentityDomain::Routine
            .fingerprint(self.payload.clone())
            .map_err(|_| invalid())
    }

    fn legacy_fingerprint(&self) -> Result<String> {
        // The original writer used the ordinary compact encoding outside the JS domain.
        let encoded = peer_protocol::javascript_json_string(&self.payload)
            .or_else(|_| serde_json::to_string(&self.payload))
            .map_err(|_| invalid())?;
        Ok(crate::sha256_hex(encoded.as_bytes()))
    }

    pub(super) fn replay(&self, mut record: Value) -> Result<Value> {
        let conflict = || ProjectError::code("OPERATION_ID_CONFLICT");
        let original = record
            .get("fingerprint")
            .and_then(Value::as_str)
            .ok_or_else(conflict)?;
        let expected = if is_legacy_json_fingerprint(original) {
            self.legacy_fingerprint()?
        } else {
            self.fingerprint()?
        };
        if original != expected {
            return Err(conflict());
        }
        record
            .as_object_mut()
            .filter(|obj| obj.len() == 2)
            .and_then(|obj| obj.shift_remove("receipt"))
            .filter(|r| r["ok"] == true && self.valid_receipt(r))
            .ok_or_else(conflict)
    }

    fn valid_receipt(&self, r: &Value) -> bool {
        let Some(fields) = r.as_object() else {
            return false;
        };
        let count = fields.len();
        match self.method {
            "set_runtime_paused" => {
                count == 4
                    && r["globallyPaused"].is_boolean()
                    && r["globallyPaused"] == self.payload["paused"]
                    && r["activeRunIds"].as_array().is_some_and(|ids| {
                        ids.iter()
                            .all(|id| id.as_str().is_some_and(|s| !s.is_empty()))
                    })
                    && r["updatedAt"].as_str().is_some_and(|t| instant(t).is_ok())
            }
            "cancel" | "run_now" => {
                let Ok(run) = serde_json::from_value::<RoutineRun>(r["run"].clone()) else {
                    return false;
                };
                if json!(&run) != r["run"] || run.id.is_empty() || run.routine_id.is_empty() {
                    return false;
                }
                if self.method == "cancel" {
                    let live = matches!(
                        run.status,
                        RoutineRunStatus::Running
                            | RoutineRunStatus::WaitingPermission
                            | RoutineRunStatus::WaitingUser
                    );
                    count == 3
                        && run.id == self.target
                        && r["cancelLive"] == live
                        && !matches!(
                            run.status,
                            RoutineRunStatus::Queued | RoutineRunStatus::Preparing
                        )
                } else {
                    count == 4
                        && run.routine_id == self.target
                        && run.retry_of.as_deref() == self.payload["retryOf"].as_str()
                        && matches!(
                            run.status,
                            RoutineRunStatus::Queued | RoutineRunStatus::Skipped
                        )
                        && r["runId"] == run.id
                        && r["status"] == json!(run.status)
                        && self.payload["expectedRevision"] == run.definition_revision
                }
            }
            "create"
            | "create_compatibility"
            | "update_compatibility"
            | "update"
            | "toggle"
            | "delete" => {
                let Ok(row) = serde_json::from_value::<Routine>(r["routine"].clone()) else {
                    return false;
                };
                let expected = if self.target.is_empty() {
                    Some(1)
                } else {
                    self.payload["expectedRevision"]
                        .as_u64()
                        .and_then(|n| n.checked_add(1))
                };
                if row.id.is_empty()
                    || json!(&row) != r["routine"]
                    || (!self.target.is_empty() && row.id != self.target)
                    || expected != Some(row.revision)
                {
                    return false;
                }
                if self.method.ends_with("_compatibility") {
                    return count == 3 && self.valid_compatibility(&row, &r["definition"]);
                }
                if self.method == "create" {
                    return count == 2 && !row.archived && json!(row.definition) == self.payload;
                }
                if self.method == "update" {
                    let Some(patch) = self.payload["patch"].as_object() else {
                        return false;
                    };
                    // Re-project the original typed patch on the receipt itself.
                    // No present-day definition can prove what this call changed.
                    let mut shape = json!(&row.definition);
                    for (key, value) in patch {
                        if shape.get(key).is_none() {
                            return false;
                        }
                        shape[key] = value.clone();
                    }
                    if serde_json::from_value::<RoutineDefinition>(shape)
                        .as_ref()
                        .ok()
                        != Some(&row.definition)
                    {
                        return false;
                    }
                }
                if self.method == "toggle" && self.payload["enabled"] != row.definition.enabled {
                    return false;
                }
                if self.method == "delete" && (!row.archived || row.definition.enabled) {
                    return false;
                }
                match r.get("activeRun") {
                    None => count == 2,
                    Some(raw) => {
                        count == 3
                            && serde_json::from_value::<RoutineRun>(raw.clone())
                                .is_ok_and(|run| run.routine_id == row.id && json!(&run) == *raw)
                    }
                }
            }
            _ => false,
        }
    }

    fn valid_compatibility(&self, row: &Routine, definition: &Value) -> bool {
        if definition["automationId"] != row.id
            || definition["version"] != row.revision
            || definition["name"] != row.definition.name
            || definition["prompt"] != row.definition.prompt
            || definition.get("nextRunAt") != Some(&json!(row.next_run_at))
            || !definition["workspacePath"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            || !["createdAt", "updatedAt"]
                .iter()
                .all(|k| definition[*k].as_str().is_some_and(|t| instant(t).is_ok()))
        {
            return false;
        }
        let create = self.method == "create_compatibility";
        let Some(input) = self.payload[if create { "definition" } else { "patch" }].as_object()
        else {
            return false;
        };
        let paused = definition["status"] == "paused"
            && !row.definition.enabled
            && matches!(
                definition["diagnostic"].as_str(),
                Some(
                    "LEGACY_TARGET_UNBOUND"
                        | "LEGACY_TRIGGER_REVIEW_REQUIRED"
                        | "LEGACY_GRANT_REVIEW_REQUIRED"
                )
            );
        if create
            && (definition["createdAt"] != definition["updatedAt"]
                || (!paused
                    && definition["status"]
                        != if input.get("enable") == Some(&Value::Bool(true)) {
                            "active"
                        } else {
                            "draft"
                        }))
        {
            return false;
        }
        input.iter().all(|(key, value)| {
            (create
                && matches!(
                    key.as_str(),
                    "automationId" | "version" | "createdAt" | "updatedAt" | "status" | "nextRunAt"
                ))
                || (paused && matches!(key.as_str(), "status" | "diagnostic"))
                || definition.get(key) == Some(value)
        })
    }
}
