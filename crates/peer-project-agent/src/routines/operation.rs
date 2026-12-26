//! A receipt belongs to one method, target and operation. The request
//! representation changes only for a previously unseen key, under the writer.
use super::*;
use peer_protocol::routine::{RoutineOutputMode, RoutineTrigger};
use peer_protocol::{JsonIdentityDomain, is_legacy_json_fingerprint};
use serde::Serialize;

struct Receipt<'a> {
    result: &'a Value,
    legacy: bool,
}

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
        let legacy = is_legacy_json_fingerprint(original);
        let expected = if legacy {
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
            .filter(|result| {
                let r = Receipt { result, legacy };
                result["ok"] == true && self.valid_receipt(r)
            })
            .ok_or_else(conflict)
    }

    fn valid_receipt(&self, receipt: Receipt<'_>) -> bool {
        let r = receipt.result;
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
                if matches!(
                    self.method,
                    "create" | "update" | "create_compatibility" | "update_compatibility"
                ) {
                    if (self.target.is_empty() && !crate::is_uuid_v4(&row.id))
                        || row
                            .next_run_at
                            .as_deref()
                            .is_some_and(|t| instant(t).is_err())
                        || (row.last_run_status.is_none() && row.last_run_summary.is_some())
                    {
                        return false;
                    }
                    if self.method.ends_with("_compatibility") {
                        return count == 3 && self.valid_compatibility(&row, receipt);
                    }
                    if !valid_typed_result(&row, self.method == "create") {
                        return false;
                    }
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

    fn valid_compatibility(&self, row: &Routine, receipt: Receipt<'_>) -> bool {
        let result = receipt.result;
        let definition = &result["definition"];
        if validate_compatibility_source(definition, &row.definition).is_err() {
            return false;
        }
        let Some(at) = definition["updatedAt"]
            .as_str()
            .and_then(|t| instant(t).ok())
        else {
            return false;
        };
        let create = self.method == "create_compatibility";
        // Before the revision-isolation fix the definition could omit this
        // counter. Only unversioned fingerprints can come from that writer.
        let old_counter = receipt.legacy && definition.get("consecutiveFailures").is_none();
        let status_only = self.payload["patch"]
            .as_object()
            .is_some_and(|p| p.len() == 1 && p.contains_key("status"));
        let original = if create {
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
                || (!old_counter
                    && input["consecutiveFailures"]
                        .as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .is_none())
            {
                return false;
            }
            for (key, value) in patch {
                input[key] = value.clone();
            }
            if !status_only && !old_counter {
                input["consecutiveFailures"] = json!(0);
            }
            input["nextRunAt"] = Value::Null;
            input
        };
        let target =
            (!row.definition.target_id.is_empty()).then(|| row.definition.target_id.clone());
        let Ok(mut expected) = crate::routine_migration::legacy_projection(&original, target, at)
        else {
            return false;
        };
        // A supplied creation slot wins. For generated cron slots the original
        // wall clock is unavailable. Check membership in the recorded schedule
        // instead of calculating a new slot using today's clock.
        if matches!(
            expected.routine.definition.trigger,
            RoutineTrigger::Cron { .. }
        ) && original["nextRunAt"]
            .as_str()
            .is_none_or(|t| instant(t).is_err())
        {
            let Ok(cron) = RoutineSchedule::compile(&expected.routine.definition.trigger, at)
            else {
                return false;
            };
            let Some(slot) = row.next_run_at.as_deref().and_then(|t| instant(t).ok()) else {
                return false;
            };
            if cron.latest_at_or_before(slot) != Some(slot) {
                return false;
            }
            expected.routine.next_run_at = Some(timestamp(slot));
        }
        if !create {
            if old_counter {
                expected.routine.consecutive_failures = row.consecutive_failures;
            }
            // A retained backoff can put a one-shot slot in the past.
            if (status_only || receipt.legacy)
                && row.next_run_at.is_none()
                && crate::routine_migration::legacy_once(&original["schedule"]).is_some()
            {
                expected.routine.next_run_at = None;
            }
            // The updater carries these prior facts forward. They cannot be
            // inferred from a newer run and neither is present in the patch.
            expected.routine.last_run_status = row.last_run_status;
            expected.routine.last_run_summary = row.last_run_summary.clone();
        }
        compatibility_receipt(&expected, &original) == *result
    }
}

// Typed updates validate the whole definition, including fields not in the
// patch. Check only its stable domain here, never current Bot or group state.
fn valid_typed_result(row: &Routine, create: bool) -> bool {
    let definition = &row.definition;
    let target = &definition.target_id;
    let bound = match definition.target_kind {
        RoutineTargetKind::Bot => crate::is_valid_workspace_id(target),
        RoutineTargetKind::GroupChat => canonical_v4(target),
    };
    if !bound
        || validate_text(definition).is_err()
        || (definition.output_mode == RoutineOutputMode::UpdatePage
            && !definition
                .target_page_id
                .as_deref()
                .is_some_and(canonical_v4))
    {
        return false;
    }
    // The anchor is not persisted in a typed receipt. It does not affect
    // trigger validity. An update can also inherit a legacy one-shot slot.
    match RoutineSchedule::compile(&definition.trigger, DateTime::UNIX_EPOCH) {
        Err(_) => false,
        Ok(RoutineSchedule::Manual) if create => row.next_run_at.is_none(),
        Ok(RoutineSchedule::Once(slot)) if create => row.next_run_at == Some(timestamp(slot)),
        Ok(_) => true,
    }
}

// Group and document stores require the canonical lowercase v4 spelling.
fn canonical_v4(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|uuid| uuid.get_version_num() == 4 && uuid.to_string() == id)
}
