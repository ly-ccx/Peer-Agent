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
        match self.method {
            "set_runtime_paused" => {
                r["globallyPaused"].is_boolean()
                    && r["globallyPaused"] == self.payload["paused"]
                    && r["activeRunIds"]
                        .as_array()
                        .is_some_and(|ids| ids.iter().all(Value::is_string))
                    && r["updatedAt"].as_str().is_some_and(|t| instant(t).is_ok())
            }
            "cancel" | "run_now" => {
                let Ok(run) = serde_json::from_value::<RoutineRun>(r["run"].clone()) else {
                    return false;
                };
                if self.method == "cancel" {
                    run.id == self.target && r["cancelLive"].is_boolean()
                } else {
                    run.routine_id == self.target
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
                if row.id.is_empty()
                    || if self.target.is_empty() {
                        row.revision != 1
                    } else {
                        row.id != self.target
                            || self.payload["expectedRevision"]
                                .as_u64()
                                .and_then(|n| n.checked_add(1))
                                != Some(row.revision)
                    }
                {
                    return false;
                }
                if self.method.ends_with("_compatibility")
                    && (r["definition"]["automationId"] != row.id
                        || r["definition"]["version"] != row.revision)
                {
                    return false;
                }
                if self.method == "create" && json!(row.definition) != self.payload {
                    return false;
                }
                if self.method == "toggle" && self.payload["enabled"] != row.definition.enabled {
                    return false;
                }
                if self.method == "delete" && !row.archived {
                    return false;
                }
                r.get("activeRun").is_none_or(|run| {
                    serde_json::from_value::<RoutineRun>(run.clone())
                        .is_ok_and(|run| run.routine_id == row.id)
                })
            }
            _ => false,
        }
    }
}
