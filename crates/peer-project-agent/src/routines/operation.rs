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
                        && run.snapshot.as_ref().is_none_or(|s| {
                            s["manual"] == true && s["definitionVersion"] == run.definition_revision
                        })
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
                    return count == 3 && self.valid_compatibility(&row, r);
                }
                if self.method == "create" {
                    return count == 2
                        && !row.archived
                        && row.last_run_status.is_none()
                        && row.last_run_summary.is_none()
                        && row.consecutive_failures == 0
                        && json!(row.definition) == self.payload;
                }
                if self.method != "delete" && row.archived {
                    return false;
                }
                if self.method == "update" {
                    if row.consecutive_failures != 0 {
                        return false;
                    }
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

    fn valid_compatibility(&self, row: &Routine, result: &Value) -> bool {
        let definition = &result["definition"];
        let Some(at) = definition["updatedAt"]
            .as_str()
            .and_then(|t| instant(t).ok())
        else {
            return false;
        };
        let create = self.method == "create_compatibility";
        let mut original = if create {
            let mut input = self.payload["definition"].clone();
            if !input.is_object() {
                return false;
            }
            initialize_compatibility(&mut input, &row.id, at);
            input
        } else {
            let Some(patch) = self.payload["patch"].as_object() else {
                return false;
            };
            let mut input = definition.clone();
            if !input.is_object()
                || !input["status"].is_string()
                || input["consecutiveFailures"].as_u64().is_none()
            {
                return false;
            }
            for (key, value) in patch {
                input[key] = value.clone();
            }
            if !(patch.len() == 1 && patch.contains_key("status")) {
                input["consecutiveFailures"] = json!(0);
            }
            input
        };
        // The clock used to find the next cron slot and a previous backoff
        // are not persisted here. Check their two copies, never reschedule.
        if !create
            || (original["nextRunAt"].as_str().is_none()
                && matches!(
                    row.definition.trigger,
                    peer_protocol::routine::RoutineTrigger::Cron { .. }
                ))
        {
            original["nextRunAt"] = json!(&row.next_run_at);
        }
        let target =
            (!row.definition.target_id.is_empty()).then(|| row.definition.target_id.clone());
        let Ok(mut expected) = crate::routine_migration::legacy_projection(&original, target, at)
        else {
            return false;
        };
        if !create {
            // The updater carries these prior facts forward. They cannot be
            // inferred from a newer run and neither is present in the patch.
            expected.routine.last_run_status = row.last_run_status;
            expected.routine.last_run_summary = row.last_run_summary.clone();
        }
        compatibility_receipt(&expected, &original) == *result
    }
}
