//! Import the legacy facts once after the host certifies that its writer drained.
use crate::{ProjectError, ProjectRegistry, now_iso, routine_schedule::RoutineSchedule};
use chrono::{DateTime, SecondsFormat, Utc};
use peer_protocol::routine::{
    Routine, RoutineDefinition, RoutineMisfirePolicy, RoutineOutputMode, RoutineRun,
    RoutineRunStatus, RoutineTargetKind, RoutineTrigger,
};
use peer_store::{
    StoreError,
    routine::{
        RoutineEntry, RoutineStore,
        legacy::{LEGACY_WRITER_FLOOR, LegacyAutomations},
    },
};
use serde_json::{Value, json};
use std::path::Path;

pub(crate) const CUTOVER: &str = "legacy_cutover";

pub const CUTOVER_REQUIRED: &str = "LEGACY_WRITER_CUTOVER_REQUIRED";

#[derive(Clone)]
pub struct LegacyExecution {
    pub capability_ceiling: Vec<String>,
    pub timeout_ms: u64,
    pub queue_latest: bool,
}

pub fn execution_ceiling(row: &Value) -> Option<LegacyExecution> {
    let grant = &row["grant"];
    let budget = &row["budget"];
    if grant["preset"] != "observe"
        || grant["workspacePath"] != row["workspacePath"]
        || !grant["askCapabilityIds"]
            .as_array()
            .is_some_and(Vec::is_empty)
        || !row["modelProviderId"].is_null()
        || ["maxTokens", "maxCostUsd", "maxRunsPerDay"]
            .into_iter()
            .any(|key| !budget[key].is_null())
    {
        return None;
    }
    let timeout_ms = budget["timeoutMs"]
        .as_u64()
        .filter(|ms| (1_000..=86_400_000).contains(ms))?;
    const READ_CAPABILITIES: &[&str] = &[
        "local.file.read",
        "local.file.list",
        "local.file.search",
        "local.git.query",
    ];
    let mut ceiling = Vec::new();
    let blocked = grant["blockedCapabilityIds"].as_array()?;
    for capability in grant["allowedCapabilityIds"].as_array()? {
        let id = capability.as_str()?;
        if !READ_CAPABILITIES.contains(&id) {
            return None;
        }
        if !blocked.contains(capability) {
            ceiling.push(id.to_owned());
        }
    }
    ceiling.sort();
    ceiling.dedup();
    Some(LegacyExecution {
        capability_ceiling: ceiling,
        timeout_ms,
        queue_latest: row["overlapPolicy"] == "queue_latest",
    })
}

pub(crate) fn target_still_bound(home: &Path, row: &Value, target: &str) -> bool {
    let Some(original) = row["workspacePath"].as_str() else {
        return false;
    };
    let Ok(Some(entry)) = ProjectRegistry::new(home).find_by_path(original) else {
        return false;
    };
    entry.workspace_id == target
        && [original, entry.path.as_str()].into_iter().all(|path| {
            std::fs::canonicalize(path).is_ok_and(|actual| actual == Path::new(&entry.real_path))
        })
}

pub fn pending_legacy(home: &Path) -> Result<Vec<Value>, ProjectError> {
    let Some(legacy) = LegacyAutomations::open(home)? else {
        return Ok(Vec::new());
    };
    let Some(definitions) = legacy.definitions()? else {
        return Ok(Vec::new());
    };
    let complete = RoutineStore::new(home).transaction(|tx| {
        Ok::<_, StoreError>(
            tx.setting(CUTOVER)?
                .is_some_and(|marker| marker["state"] == "complete"),
        )
    })?;
    if complete {
        return Ok(Vec::new());
    }
    Ok(definitions["definitions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            json!({
                "id": item["automationId"], "name": item["name"], "revision": item["version"],
                "enabled": false, "sourceKind": "legacy_automation",
                "legacyDefinition": item,
                "diagnostic": CUTOVER_REQUIRED, "archived": item["status"] == "archived",
            })
        })
        .collect())
}

pub fn cutover_legacy(home: &Path, source: &str) -> Result<Value, ProjectError> {
    let store = RoutineStore::new(home);
    let empty = || {
        store.transaction(|tx| match tx.setting(CUTOVER)? {
            Some(marker) if marker["state"] == "complete" => Ok(cutover_receipt(&marker)),
            Some(_) => Err(ProjectError::code("LEGACY_CUTOVER_SOURCE_CHANGED")),
            None => Ok(json!({"ok":true,"state":"empty"})),
        })
    };
    let Some(legacy) = LegacyAutomations::open(home)? else {
        return empty();
    };
    let fence = legacy.cutover()?;
    let Some(definitions) = legacy.definitions()? else {
        return empty();
    };
    let runtime_file = legacy.runtime()?;
    let runtime = runtime_file.clone().unwrap_or_else(|| {
        json!({
            "schemaVersion":1,"runtime":{"globallyPaused":false,"activeRunIds":[]}
        })
    });
    let mut fenced_definitions = definitions.clone();
    fenced_definitions["schemaVersion"] = json!(LEGACY_WRITER_FLOOR);
    fenced_definitions["minimumWriterVersion"] = json!(LEGACY_WRITER_FLOOR);
    let fence_id = uuid::Uuid::new_v4().to_string();
    let paused_runtime = |original: &Value, id: &Value| {
        let mut fenced = original.clone();
        fenced["runtime"]["globallyPaused"] = json!(true);
        fenced["routineCutoverId"] = id.clone();
        fenced
    };
    let digest = |document: &Value| {
        let mut canonical = document.clone();
        canonical.sort_all_objects();
        crate::sha256_hex(canonical.to_string().as_bytes())
    };
    let original_defs = digest(&definitions);
    let original_runtime = digest(&json!(runtime_file));
    let marker = store.transaction(|tx| {
        if let Some(marker) = tx.setting(CUTOVER)? {
            if marker["state"] == "complete" {
                return Ok(marker);
            }
            let snapshot = &marker["snapshot"];
            if snapshot["fenceId"].as_str().is_none() {
                return Err(ProjectError::code("LEGACY_CUTOVER_SNAPSHOT_UNAVAILABLE"));
            }
            // A crash may occur after either atomic file replacement. Accept only
            // the three source pairs reachable in this specific write order.
            let original = snapshot["definitions"] == original_defs;
            let paused = snapshot["pausedRuntime"] == original_runtime;
            let untouched = original && snapshot["runtime"] == original_runtime;
            let fencing = paused && (original || snapshot["fencedDefinitions"] == original_defs);
            if marker["state"] != "imported" || !(untouched || fencing)
                || snapshot["runs"] != fence.visit_runs(|_| Ok(()))?
            {
                return Err(ProjectError::code("LEGACY_CUTOVER_SOURCE_CHANGED"));
            }
            return Ok(marker);
        }
        if definitions["schemaVersion"] != 1 || definitions["minimumWriterVersion"].as_u64().is_some_and(|n| n > 1) {
            return Err(ProjectError::code("LEGACY_CUTOVER_MARKER_MISSING"));
        }
        let registry = ProjectRegistry::new(home);
        let definitions = definitions["definitions"].as_array().ok_or(StoreError::HistoryCorrupt)?;
        for row in definitions {
            let id = nonempty(row, "automationId")?;
            if tx.get(id)?.is_some() {
                return Err(ProjectError::code("LEGACY_ROUTINE_ID_CONFLICT"));
            }
            let mut entry = legacy_entry(&registry, row)?;
            entry.legacy_needs_cutover = true;
            tx.put(&entry)?;
        }
        let mut imported_runs = 0usize;
        let runs_digest = fence.visit_runs(|row| {
            let run = legacy_run(&row)?;
            // Keep orphaned legacy files in their original location. They do
            // not authorize inventing a new executable definition.
            if tx.get(&run.routine_id)?.is_some() {
                tx.insert_run(&run, &format!("legacy:{}", run.id), "", Some(&row))?;
                imported_runs += 1;
            }
            Ok(())
        })?;
        let marker = json!({
            "ok": true, "state": "imported", "source": source, "minimumWriterVersion": LEGACY_WRITER_FLOOR,
            "attestedAt": now_iso(), "definitions": definitions.len(), "runs": imported_runs,
            "legacyRuntime": runtime, "snapshot": {
                "definitions":original_defs, "runtime":original_runtime, "runs":runs_digest,
                "fenceId":fence_id,"fencedDefinitions":digest(&fenced_definitions),
                "pausedRuntime":digest(&paused_runtime(&runtime, &json!(fence_id))),
            },
        });
        tx.set_setting(CUTOVER, &marker)?;
        Ok(marker)
    })?;
    if marker["state"] == "complete" {
        return Ok(cutover_receipt(&marker));
    }
    let paused = paused_runtime(&marker["legacyRuntime"], &marker["snapshot"]["fenceId"]);
    fence.fence(&fenced_definitions, &paused)?;
    store.transaction(|tx| {
        let mut marker = marker;
        marker["state"] = json!("complete");
        if tx.setting("globally_paused")?.is_none() {
            tx.set_setting(
                "globally_paused",
                &json!(marker["legacyRuntime"]["runtime"]["globallyPaused"] == true),
            )?;
        }
        tx.set_setting(CUTOVER, &marker)?;
        Ok(cutover_receipt(&marker))
    })
}

fn cutover_receipt(marker: &Value) -> Value {
    json!({"ok":true,"state":marker["state"],"definitions":marker["definitions"],
        "runs":marker["runs"],"minimumWriterVersion":marker["minimumWriterVersion"],
        "globallyPaused":marker["legacyRuntime"]["runtime"]["globallyPaused"]})
}

pub(crate) fn legacy_entry(
    registry: &ProjectRegistry,
    row: &Value,
) -> Result<RoutineEntry, ProjectError> {
    let workspace = nonempty(row, "workspacePath")?;
    let target = registry
        .find_by_path(workspace)?
        .map(|target| target.workspace_id);
    legacy_projection(row, target, Utc::now())
}

/// Pure projection shared by the writer and receipt verification. A historical
/// target is a recorded fact, never a lookup against today's workspace registry.
pub(crate) fn legacy_projection(
    row: &Value,
    target: Option<String>,
    now: DateTime<Utc>,
) -> Result<RoutineEntry, ProjectError> {
    let id = nonempty(row, "automationId")?;
    let name = nonempty(row, "name")?;
    let prompt = nonempty(row, "prompt")?;
    let created_at = nonempty(row, "createdAt")?;
    nonempty(row, "workspacePath")?;
    let revision = row["version"]
        .as_u64()
        .filter(|version| *version > 0)
        .ok_or(StoreError::HistoryCorrupt)?;
    let once = legacy_once(&row["schedule"]);
    let trigger =
        mapped_cron(&row["schedule"], now).or_else(|| once.map(|_| RoutineTrigger::Manual));
    let diagnostic = if target.is_none() {
        Some("LEGACY_TARGET_UNBOUND")
    } else if trigger.is_none() {
        Some("LEGACY_TRIGGER_REVIEW_REQUIRED")
    } else if execution_ceiling(row).is_none() {
        Some("LEGACY_GRANT_REVIEW_REQUIRED")
    } else {
        None
    };
    let next = row["nextRunAt"]
        .as_str()
        .and_then(|value| value.parse::<DateTime<Utc>>().ok())
        .or(once)
        .or_else(|| {
            trigger
                .as_ref()
                .and_then(|trigger| RoutineSchedule::compile(trigger, now).ok())
                .and_then(|schedule| schedule.next_after(now))
        });
    Ok(RoutineEntry {
        routine: Routine {
            id: id.into(),
            definition: RoutineDefinition {
                name: name.into(),
                prompt: prompt.into(),
                trigger: trigger.unwrap_or(RoutineTrigger::Manual),
                target_kind: RoutineTargetKind::Bot,
                target_id: target.unwrap_or_default(),
                output_mode: RoutineOutputMode::ChatOnly,
                target_page_id: None,
                enabled: diagnostic.is_none() && row["status"] == "active",
                misfire_policy: if row["missedRunPolicy"] == "run_latest" {
                    RoutineMisfirePolicy::RunOnceCoalesced
                } else {
                    RoutineMisfirePolicy::SkipToNext
                },
            },
            next_run_at: next.map(|time| time.to_rfc3339_opts(SecondsFormat::Millis, true)),
            last_run_status: None,
            last_run_summary: None,
            consecutive_failures: row["consecutiveFailures"]
                .as_u64()
                .and_then(|count| u32::try_from(count).ok())
                .unwrap_or_default(),
            revision,
            archived: row["status"] == "archived",
        },
        created_at: created_at.into(),
        backoff_until: None,
        legacy: Some(row.clone()),
        legacy_needs_cutover: false,
        diagnostic: diagnostic.map(str::to_owned),
    })
}

pub fn legacy_once(schedule: &Value) -> Option<DateTime<Utc>> {
    if schedule["kind"] != "once" {
        return None;
    }
    schedule["timezone"]
        .as_str()?
        .parse::<chrono_tz::Tz>()
        .ok()?;
    schedule["onceAt"].as_str()?.parse().ok()
}

fn mapped_cron(schedule: &Value, now: DateTime<Utc>) -> Option<RoutineTrigger> {
    let timezone = schedule["timezone"].as_str()?;
    let hour = || schedule["hour"].as_u64().filter(|value| *value < 24);
    let minute = || schedule["minute"].as_u64().filter(|value| *value < 60);
    let expression = match schedule["kind"].as_str()? {
        "hourly" => {
            let step = schedule["everyHours"].as_u64().unwrap_or(1);
            if !(1..=24).contains(&step) {
                return None;
            }
            format!("{} */{step} * * *", minute().unwrap_or(0))
        }
        "daily" => format!("{} {} * * *", minute()?, hour()?),
        "weekdays" => format!("{} {} * * 1-5", minute()?, hour()?),
        "weekly" => {
            let days = schedule["weekdays"]
                .as_array()?
                .iter()
                .map(|day| {
                    day.as_u64()
                        .filter(|value| (1..=7).contains(value))
                        .map(|day| day.to_string())
                })
                .collect::<Option<Vec<_>>>()?;
            format!("{} {} * * {}", minute()?, hour()?, days.join(","))
        }
        "monthly" => format!(
            "{} {} {} * *",
            minute()?,
            hour()?,
            schedule["dayOfMonth"].as_u64()?
        ),
        "custom_cron" => {
            let expression = schedule["cron"].as_str()?;
            let fields: Vec<_> = expression.split_whitespace().collect();
            // The old scheduler intersected both day fields. D7 uses standard
            // five-field cron, where both restricted day fields are a union.
            let [_, _, day, _, weekday] = fields.as_slice() else {
                return None;
            };
            if *day != "*" && *weekday != "*" {
                return None;
            }
            expression.to_owned()
        }
        _ => return None,
    };
    let trigger = RoutineTrigger::Cron {
        expression,
        timezone: timezone.into(),
    };
    RoutineSchedule::compile(&trigger, now).ok()?;
    Some(trigger)
}

fn nonempty<'a>(value: &'a Value, name: &str) -> Result<&'a str, StoreError> {
    value[name]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or(StoreError::HistoryCorrupt)
}

fn legacy_run(row: &Value) -> Result<RoutineRun, StoreError> {
    let status = match row["status"].as_str() {
        Some("succeeded") => RoutineRunStatus::Succeeded,
        Some("failed") => RoutineRunStatus::Failed,
        Some("skipped") => RoutineRunStatus::Skipped,
        Some("cancelled") => RoutineRunStatus::Cancelled,
        Some("timed_out") => RoutineRunStatus::TimedOut,
        _ => RoutineRunStatus::Blocked,
    };
    let reason = if status == RoutineRunStatus::Blocked {
        Some("LEGACY_RUN_REQUIRES_RECONCILIATION".into())
    } else {
        ["failureReason", "skippedReason"]
            .into_iter()
            .find_map(|key| row[key].as_str().map(str::to_owned))
    };
    Ok(RoutineRun {
        id: nonempty(row, "runId")?.into(),
        routine_id: nonempty(row, "automationId")?.into(),
        definition_revision: row["snapshot"]["definitionVersion"]
            .as_u64()
            .ok_or(StoreError::HistoryCorrupt)?,
        snapshot: row.get("snapshot").cloned(),
        scheduled_for: nonempty(row, "scheduledAt")?.into(),
        status,
        reason,
        summary: row["receipt"]["summary"].as_str().map(str::to_owned),
        approval_id: None,
        conversation_id: row["conversationId"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| row["conversationId"].as_u64().map(|id| id.to_string())),
        message_id: None,
        page_id: None,
        page_revision: None,
        retry_of: row["sourceRunId"].as_str().map(str::to_owned),
    })
}
