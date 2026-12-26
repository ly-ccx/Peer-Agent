//! Routine definition and run transitions. Tool execution stays with the Bot host.
use crate::{
    BotProfileStore, ProjectError,
    group_chat::GroupChatOrchestrator,
    is_valid_input_id,
    routine_schedule::RoutineSchedule,
    sha256_json,
    workspace_index::{self, IndexPage},
};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use peer_protocol::routine::{
    Routine, RoutineDefinition, RoutineRun, RoutineRunStatus, RoutineTargetKind,
};
use peer_store::{
    StoreError,
    routine::{RoutineEntry, RoutineStore, RoutineTransaction},
};
mod operation;
use operation::Operation;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, ProjectError>;

pub type RoutineClock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;
pub type RoutineChanged = Arc<dyn Fn(String, u64) + Send + Sync>;

#[derive(Clone)]
pub(crate) struct RoutineToolHooks {
    pub(crate) clock: RoutineClock,
    pub(crate) changed: Option<RoutineChanged>,
}

impl Default for RoutineToolHooks {
    fn default() -> Self {
        Self {
            clock: Arc::new(Utc::now),
            changed: None,
        }
    }
}

pub struct RoutineService {
    home: PathBuf,
    store: RoutineStore,
}

pub struct ClaimedRoutine {
    pub routine: Routine,
    pub run: RoutineRun,
    pub legacy: Option<crate::routine_migration::LegacyExecution>,
}

pub struct DueRoutines {
    pub jobs: Vec<ClaimedRoutine>,
    pub changed: Vec<(String, u64)>,
    pub next_check: Option<Duration>,
}

impl RoutineService {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.to_owned(),
            store: RoutineStore::new(home),
        }
    }

    pub fn list(&self, filters: &Value, page: &IndexPage) -> Result<Value> {
        self.list_scoped(filters, page, None)
    }

    pub(crate) fn list_scoped(
        &self,
        filters: &Value,
        page: &IndexPage,
        actor: Option<&RoutineActor>,
    ) -> Result<Value> {
        let read = |tx: &RoutineTransaction<'_>| -> Result<_> {
            let complete = cutover_complete(tx)?;
            let entries = tx
                .list()?
                .into_iter()
                .filter(|entry| complete || !entry.legacy_needs_cutover)
                .filter(|entry| {
                    actor.is_none_or(|actor| {
                        actor
                            .authorize(
                                &self.home,
                                entry.routine.definition.target_kind,
                                &entry.routine.definition.target_id,
                            )
                            .is_ok()
                    })
                })
                .map(|entry| {
                    let latest = tx.latest_run(&entry.routine.id)?;
                    let active = tx.active_run(&entry.routine.id)?;
                    Ok((entry, latest, active))
                })
                .collect::<std::result::Result<Vec<_>, StoreError>>()?;
            Ok((entries, tx.setting("globally_paused")? == Some(json!(true))))
        };
        let (entries, globally_paused) = if actor.is_some() {
            self.store.read(read)?.unwrap_or_default()
        } else {
            self.store.transaction(read)?
        };
        let mut items: Vec<_> = entries
            .into_iter()
            .filter_map(|(entry, latest_run, active_run)| {
                let mut wire = json!(entry.routine);
                if !filter(&wire, filters, "targetKind")
                    || !filter(&wire, filters, "targetId")
                    || !filter(&wire, filters, "enabled")
                    || !filter(&wire, filters, "archived")
                {
                    return None;
                }
                if actor.is_some()
                    && let Some(prompt) = wire["prompt"].as_str()
                {
                    wire["prompt"] = json!(prompt.chars().take(512).collect::<String>());
                }
                wire["sourceKind"] = json!(if entry.legacy.is_some() {
                    "legacy_automation"
                } else {
                    "routine"
                });
                if let Some(legacy) = entry.legacy.filter(|_| actor.is_none()) {
                    wire["legacyDefinition"] = legacy;
                }
                if let Some(mut run) = active_run {
                    if actor.is_some() {
                        run.snapshot = None;
                    }
                    wire["activeRun"] = json!(run);
                }
                if let Some(mut run) = latest_run {
                    if actor.is_some() {
                        run.snapshot = None;
                    }
                    wire["latestRun"] = json!(run);
                }
                if let Some(diagnostic) = entry.diagnostic {
                    wire["diagnostic"] = json!(diagnostic);
                }
                Some(wire)
            })
            .collect();
        if actor.is_none()
            && filters["targetKind"].is_null()
            && filters["targetId"].is_null()
            && filters["enabled"] != true
        {
            items.extend(crate::routine_migration::pending_legacy(&self.home)?);
        }
        if actor.is_none() && (filters["targetKind"].is_null() || filters["targetKind"] == "bot") {
            items.extend(self.watch_projections(filters)?);
        }
        let mut reply = json!(workspace_index::window(items, filters, page)?);
        reply["globallyPaused"] = json!(globally_paused);
        Ok(reply)
    }

    pub fn set_runtime_paused(&self, request: &Value) -> Result<Value> {
        let operation = Operation::new(
            "set_runtime_paused",
            "",
            string(request, "operationId")?,
            request,
        )?;
        let paused = request["paused"].as_bool().ok_or_else(invalid)?;
        self.write(&operation, |tx| {
            tx.set_setting("globally_paused", &json!(paused))?;
            let ids: Vec<_> = tx.active_runs()?.into_iter().map(|run| run.id).collect();
            Ok(json!({"ok":true,"globallyPaused":paused,"activeRunIds":ids,"updatedAt":timestamp(Utc::now())}))
        })
    }

    fn watch_projections(&self, filters: &Value) -> Result<Vec<Value>> {
        use crate::objectives::{ObjectiveStore, WatchHost};
        let profiles = BotProfileStore::new(&self.home);
        let store = ObjectiveStore::new(&self.home);
        let host = WatchHost::new(&self.home);
        let mut items = Vec::new();
        for workspace in profiles.list_workspace_ids() {
            if filters["targetId"]
                .as_str()
                .is_some_and(|id| id != workspace)
                || !profiles
                    .read(&workspace)
                    .is_some_and(|profile| profile.is_active())
            {
                continue;
            }
            for objective in store.list(&workspace)? {
                for watch in objective.watches {
                    let Some(watch_id) = watch["watchId"].as_str() else {
                        continue;
                    };
                    let cursor = host.read_cursor(&workspace, &objective.objective_id, watch_id);
                    let enabled = watch["enabled"] != false;
                    if filters["enabled"]
                        .as_bool()
                        .is_some_and(|value| value != enabled)
                    {
                        continue;
                    }
                    items.push(json!({
                        "id": format!("watch:{workspace}:{}:{watch_id}", objective.objective_id),
                        "name": watch["name"].as_str().unwrap_or(&objective.title),
                        "sourceKind": "project_watch", "readOnly": true, "enabled": enabled,
                        "targetKind":"bot", "targetId": workspace, "cursor": cursor,
                        "managementRef": {"workspaceId":workspace,"objectiveId":objective.objective_id,"watchId":watch_id},
                    }));
                }
            }
        }
        Ok(items)
    }

    pub fn create(
        &self,
        operation_id: &str,
        definition: RoutineDefinition,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        self.create_scoped(operation_id, definition, now, None)
    }

    pub(crate) fn create_scoped(
        &self,
        operation_id: &str,
        definition: RoutineDefinition,
        now: DateTime<Utc>,
        actor: Option<&RoutineActor>,
    ) -> Result<Value> {
        let operation = Operation::new("create", "", operation_id, &definition)?;
        self.write_guarded(
            &operation,
            |_| self.authorize(actor, &definition),
            |tx| {
                self.validate(&definition)?;
                let schedule = RoutineSchedule::compile(&definition.trigger, now)?;
                let next_run_at = schedule.next_after(now).map(timestamp);
                if matches!(schedule, RoutineSchedule::Once(_)) && next_run_at.is_none() {
                    return Err(ProjectError::code("ROUTINE_ONCE_IN_PAST"));
                }
                let entry = RoutineEntry {
                    routine: Routine {
                        id: Uuid::new_v4().to_string(),
                        next_run_at,
                        definition: definition.clone(),
                        last_run_status: None,
                        last_run_summary: None,
                        consecutive_failures: 0,
                        revision: 1,
                        archived: false,
                    },
                    created_at: timestamp(now),
                    backoff_until: None,
                    legacy: None,
                    legacy_needs_cutover: false,
                    diagnostic: None,
                };
                tx.put(&entry)?;
                Ok(json!({"ok":true,"routine":entry.routine}))
            },
        )
    }

    fn compatibility_entry(&self, row: &Value) -> Result<RoutineEntry> {
        let registry = crate::ProjectRegistry::new(&self.home);
        let entry = crate::routine_migration::legacy_entry(&registry, row)?;
        validate_compatibility_source(row, &entry.routine.definition)?;
        Ok(entry)
    }

    pub fn create_compatibility(&self, request: &Value, now: DateTime<Utc>) -> Result<Value> {
        let operation = Operation::new(
            "create_compatibility",
            "",
            string(request, "operationId")?,
            request,
        )?;
        let mut row = request["definition"].clone();
        if !row.is_object() {
            return Err(invalid());
        }
        self.write(&operation, |tx| {
            initialize_compatibility(&mut row, &Uuid::new_v4().to_string(), now);
            let entry = self.compatibility_entry(&row)?;
            tx.put(&entry)?;
            Ok(compatibility_receipt(&entry, &row))
        })
    }

    pub fn update_compatibility(&self, request: &Value, now: DateTime<Utc>) -> Result<Value> {
        let id = string(request, "routineId")?;
        let expected = revision(request)?;
        let operation = Operation::new(
            "update_compatibility",
            id,
            string(request, "operationId")?,
            request,
        )?;
        let patch = request["patch"].as_object().ok_or_else(invalid)?;
        self.write(&operation, |tx| {
            let previous = entry(tx, id, expected)?;
            check_cutover(tx, &previous)?;
            let mut row = previous
                .legacy
                .ok_or_else(|| ProjectError::code("ROUTINE_EDITOR_REQUIRED"))?;
            for (key, value) in patch {
                if !matches!(
                    key.as_str(),
                    "name"
                        | "prompt"
                        | "workspacePath"
                        | "modelProviderId"
                        | "schedule"
                        | "grant"
                        | "budget"
                        | "notifications"
                        | "missedRunPolicy"
                        | "overlapPolicy"
                        | "status"
                ) {
                    return Err(invalid());
                }
                row[key] = value.clone();
            }
            row["version"] = json!(next_revision(expected)?);
            row["updatedAt"] = json!(timestamp(now));
            row["nextRunAt"] = Value::Null;
            let status_only = patch.len() == 1 && patch.contains_key("status");
            row["consecutiveFailures"] = json!(if status_only {
                previous.routine.consecutive_failures
            } else {
                0
            });
            let mut entry = self.compatibility_entry(&row)?;
            entry.legacy_needs_cutover = previous.legacy_needs_cutover;
            entry.routine.last_run_status = previous.routine.last_run_status;
            entry.routine.last_run_summary = previous.routine.last_run_summary;
            if status_only {
                entry.backoff_until = previous.backoff_until;
                if let Some(until) = &entry.backoff_until {
                    entry.routine.next_run_at = schedule(&entry)?
                        .next_after(instant(until)?.max(now))
                        .map(timestamp);
                }
            }
            tx.put(&entry)?;
            Ok(compatibility_receipt(&entry, &row))
        })
    }

    pub fn mutate(&self, method: &str, request: &Value, now: DateTime<Utc>) -> Result<Value> {
        self.mutate_scoped(method, request, now, None)
    }

    pub(crate) fn mutate_scoped(
        &self,
        method: &str,
        request: &Value,
        now: DateTime<Utc>,
        actor: Option<&RoutineActor>,
    ) -> Result<Value> {
        let id = string(request, "routineId")?;
        let operation = Operation::new(method, id, string(request, "operationId")?, request)?;
        let expected = revision(request)?;
        self.write_guarded(
            &operation,
            |tx| self.authorize_existing(tx, id, actor),
            |tx| {
                let mut entry = entry(tx, id, expected)?;
                check_cutover(tx, &entry)?;
                match method {
                    "update" => {
                        let mut shape = json!(entry.routine.definition);
                        let patch = request["patch"].as_object().ok_or_else(invalid)?;
                        if patch.is_empty() {
                            return Err(invalid());
                        }
                        for (key, value) in patch {
                            if shape.get(key).is_none() {
                                return Err(invalid());
                            }
                            shape[key] = value.clone();
                        }
                        let definition = serde_json::from_value(shape).map_err(|_| invalid())?;
                        self.authorize(actor, &definition)?;
                        self.validate(&definition)?;
                        if entry.diagnostic.is_some() && definition.enabled {
                            return Err(ProjectError::code("LEGACY_ROUTINE_REVIEW_REQUIRED"));
                        }
                        entry.routine.definition = definition;
                        entry.routine.consecutive_failures = 0;
                        entry.backoff_until = None;
                    }
                    "toggle" => {
                        let enabled = request["enabled"].as_bool().ok_or_else(invalid)?;
                        if enabled {
                            if entry.diagnostic.is_some() {
                                return Err(ProjectError::code("LEGACY_ROUTINE_REVIEW_REQUIRED"));
                            }
                            self.validate(&entry.routine.definition)?;
                        }
                        entry.routine.definition.enabled = enabled;
                    }
                    "delete" if request["confirmed"] == true => {
                        entry.routine.archived = true;
                        entry.routine.definition.enabled = false;
                    }
                    _ => return Err(invalid()),
                }
                entry.routine.revision = next_revision(entry.routine.revision)?;
                let schedule = schedule(&entry)?;
                let horizon = entry
                    .backoff_until
                    .as_deref()
                    .map(instant)
                    .transpose()?
                    .map_or(now, |until| until.max(now));
                entry.routine.next_run_at = schedule.next_after(horizon).map(timestamp);
                if entry.routine.definition.enabled
                    && matches!(schedule, RoutineSchedule::Once(_))
                    && entry.routine.next_run_at.is_none()
                {
                    return Err(ProjectError::code("ROUTINE_ONCE_IN_PAST"));
                }
                tx.put(&entry)?;
                let mut receipt = json!({"ok":true,"routine":entry.routine});
                if let Some(active) = tx.active_run(id)? {
                    receipt["activeRun"] = json!(active);
                }
                Ok(receipt)
            },
        )
    }

    pub fn runs(&self, id: &str, page: &IndexPage) -> Result<Value> {
        let runs = self.store.transaction(|tx| {
            tx.get(id)?.ok_or(StoreError::NotFound)?;
            Ok::<_, ProjectError>(tx.runs(id)?)
        })?;
        Ok(json!(workspace_index::window(runs, &id, page)?))
    }

    pub fn get_run(&self, request: &Value) -> Result<Value> {
        let id = request["runId"]
            .as_str()
            .filter(|id| {
                is_valid_input_id(id) || peer_store::routine::legacy::valid_legacy_run_id(id)
            })
            .ok_or_else(invalid)?;
        self.store.transaction(|tx| {
            let run = tx.run(id)?.ok_or(StoreError::NotFound)?;
            Ok(json!({"item": run}))
        })
    }

    pub fn run_legacy(&self, id: &str) -> Result<Option<Value>> {
        Ok(self.store.read(|tx| tx.run_legacy(id))?.flatten())
    }

    pub fn request_cancel(&self, request: &Value) -> Result<Value> {
        self.request_cancel_and_notify(request, |_| {})
    }

    /// Notify a live host only after a fresh cancellation transaction commits.
    pub fn request_cancel_and_notify(
        &self,
        request: &Value,
        notify: impl FnOnce(&str),
    ) -> Result<Value> {
        let mut notify_live = false;
        let id = string(request, "runId")?;
        let operation = Operation::new("cancel", id, string(request, "operationId")?, request)?;
        let receipt = self.write(&operation, |tx| {
            let mut run = tx.run(id)?.ok_or(StoreError::NotFound)?;
            let mut cancel_live = false;
            match run.status {
                RoutineRunStatus::Queued | RoutineRunStatus::Preparing => {
                    run.status = RoutineRunStatus::Cancelled;
                    run.reason = Some("CANCELLED_BY_USER".into());
                    tx.put_run(&run)?;
                }
                RoutineRunStatus::Running
                | RoutineRunStatus::WaitingPermission
                | RoutineRunStatus::WaitingUser => {
                    cancel_live = true;
                }
                _ => {}
            }
            notify_live = cancel_live;
            Ok(json!({"ok":true,"run":run,"cancelLive":cancel_live}))
        })?;
        if notify_live {
            notify(id);
        }
        Ok(receipt)
    }

    pub fn run_now(&self, request: &Value, now: DateTime<Utc>) -> Result<Value> {
        self.run_now_scoped(request, now, None)
    }

    pub(crate) fn run_now_scoped(
        &self,
        request: &Value,
        now: DateTime<Utc>,
        actor: Option<&RoutineActor>,
    ) -> Result<Value> {
        let id = string(request, "routineId")?;
        let operation_id = string(request, "operationId")?;
        let operation = Operation::new("run_now", id, operation_id, request)?;
        let expected = revision(request)?;
        self.write_guarded(
            &operation,
            |tx| self.authorize_existing(tx, id, actor),
            |tx| {
                let entry = entry(tx, id, expected)?;
                check_cutover(tx, &entry)?;
                if entry.diagnostic.is_some() {
                    return Err(ProjectError::code("LEGACY_ROUTINE_REVIEW_REQUIRED"));
                }
                if entry
                    .backoff_until
                    .as_deref()
                    .map(instant)
                    .transpose()?
                    .is_some_and(|until| until > now)
                {
                    return Err(ProjectError::code("ROUTINE_BACKOFF"));
                }
                self.validate_execution(&entry)?;
                let retry = request["retryOf"].as_str();
                if let Some(retry) = retry
                    && !tx.run(retry)?.is_some_and(|run| {
                        run.routine_id == id
                            && matches!(
                                run.status,
                                RoutineRunStatus::Failed
                                    | RoutineRunStatus::Blocked
                                    | RoutineRunStatus::TimedOut
                            )
                    })
                {
                    return Err(ProjectError::code("INVALID_ROUTINE_LINEAGE"));
                }
                let target = target_key(&entry.routine.definition);
                let mut run = make_run(&entry, now);
                if let Some(snapshot) = &mut run.snapshot {
                    snapshot["manual"] = json!(true);
                }
                run.retry_of = retry.map(str::to_owned);
                if tx.busy(id, &target)? {
                    run.status = RoutineRunStatus::Skipped;
                    run.reason = Some("ROUTINE_TARGET_BUSY".into());
                }
                tx.insert_run(&run, &operation.key, &target, None)?;
                Ok(json!({"ok":true,"runId":run.id,"status":run.status,"run":run}))
            },
        )
    }

    pub fn claim_due(&self, now: DateTime<Utc>) -> Result<DueRoutines> {
        self.store.transaction(|tx| {
            let mut batch = DueRoutines {
                jobs: Vec::new(),
                changed: Vec::new(),
                next_check: None,
            };
            if tx.setting("globally_paused")? == Some(json!(true)) {
                return Ok(batch);
            }
            let cutover_complete = cutover_complete(tx)?;
            let boundary = timestamp(now);
            for (at, id) in tx.due(&boundary)? {
                let at = instant(&at)?;
                let Some(mut entry) = tx.get(&id)? else {
                    continue;
                };
                if entry.legacy_needs_cutover && !cutover_complete {
                    continue;
                }
                // Legacy rows requiring review are kept out of the due index.
                if entry.diagnostic.is_some() {
                    entry.routine.definition.enabled = false;
                    entry.routine.revision = next_revision(entry.routine.revision)?;
                    batch.changed.push((id, entry.routine.revision));
                    tx.put(&entry)?;
                    continue;
                }
                let Some(slot) =
                    schedule(&entry)?.due(at, now, entry.routine.definition.misfire_policy)
                else {
                    continue;
                };
                let target = target_key(&entry.routine.definition);
                let mut run = make_run(&entry, slot.scheduled_for);
                let once = matches!(
                    entry.routine.definition.trigger,
                    peer_protocol::routine::RoutineTrigger::Once { .. }
                );
                if once && let Some(snapshot) = &mut run.snapshot {
                    snapshot["consumeOnce"] = json!(true);
                }
                let legacy = entry
                    .legacy
                    .as_ref()
                    .and_then(crate::routine_migration::execution_ceiling);
                let busy = tx.busy(&id, &target)?;
                let defer = !slot.skipped
                    && busy
                    && legacy.as_ref().is_some_and(|policy| policy.queue_latest);
                if defer {
                    run.reason = Some("QUEUED_LATEST".into());
                } else if slot.skipped || busy {
                    run.status = RoutineRunStatus::Skipped;
                    run.reason = Some(
                        if slot.skipped {
                            "MISFIRE"
                        } else {
                            "ROUTINE_TARGET_BUSY"
                        }
                        .into(),
                    );
                } else if let Err(error) = self.validate_execution(&entry) {
                    run.status = RoutineRunStatus::Blocked;
                    run.reason = Some(error.code.into());
                } else {
                    run.status = RoutineRunStatus::Preparing;
                    if slot.coalesced {
                        run.reason = Some("MISFIRE_COALESCED".into());
                    }
                }
                let key = format!(
                    "timed:{id}:{}:{}",
                    run.definition_revision, run.scheduled_for
                );
                if tx.run_by_key(&key)?.is_none() {
                    if run.status == RoutineRunStatus::Blocked {
                        entry.routine.definition.enabled = false;
                        entry.routine.revision = next_revision(entry.routine.revision)?;
                    }
                    if defer {
                        tx.defer_latest(&run, &key, &target)?;
                    } else {
                        tx.insert_run(&run, &key, &target, None)?;
                    }
                    if run.status == RoutineRunStatus::Preparing {
                        batch.jobs.push(ClaimedRoutine {
                            routine: entry.routine.clone(),
                            run,
                            legacy,
                        });
                    } else {
                        entry.routine.last_run_status = Some(run.status);
                        entry.routine.last_run_summary.clone_from(&run.reason);
                        if once && run.status == RoutineRunStatus::Skipped {
                            entry.routine.definition.enabled = false;
                            entry.routine.revision = next_revision(entry.routine.revision)?;
                        }
                        batch.changed.push((id.clone(), entry.routine.revision));
                    }
                }
                entry.routine.next_run_at = slot.next_run_at.map(timestamp);
                tx.put(&entry)?;
            }
            if let Some(next) = tx.next_due(&boundary)? {
                batch.next_check = Some(delay(now, instant(&next)?));
            }
            Ok(batch)
        })
    }

    pub fn claim_queued(&self, now: DateTime<Utc>) -> Result<Vec<ClaimedRoutine>> {
        self.store.transaction(|tx| {
            let mut claimed = Vec::new();
            let cutover_complete = cutover_complete(tx)?;
            // Timed keys survive recovery from Preparing to a reserved Queued row.
            let paused = tx.setting("globally_paused")? == Some(json!(true));
            for (mut run, reserved) in tx.queued_runs(paused)? {
                let item = tx.get(&run.routine_id)?;
                if !cutover_complete
                    && item
                        .as_ref()
                        .is_some_and(|entry| entry.legacy_needs_cutover)
                {
                    continue;
                }
                if !reserved
                    && let Some(entry) = &item
                    && tx.busy(&run.routine_id, &target_key(&entry.routine.definition))?
                {
                    continue;
                }
                let valid = item.as_ref().is_some_and(|entry| {
                    !entry.routine.archived
                        && (reserved || entry.routine.definition.enabled)
                        && entry.routine.revision == run.definition_revision
                        && entry.diagnostic.is_none()
                        && self.validate_execution(entry).is_ok()
                        && entry
                            .backoff_until
                            .as_deref()
                            .and_then(|ts| instant(ts).ok())
                            .is_none_or(|until| until <= now)
                });
                if valid {
                    let item = item.expect("validated entry");
                    run.status = RoutineRunStatus::Preparing;
                    tx.put_run(&run)?;
                    claimed.push(ClaimedRoutine {
                        routine: item.routine,
                        run,
                        legacy: item
                            .legacy
                            .as_ref()
                            .and_then(crate::routine_migration::execution_ceiling),
                    });
                } else {
                    run.status = RoutineRunStatus::Blocked;
                    run.reason = Some("ROUTINE_TARGET_CHANGED".into());
                    tx.put_run(&run)?;
                }
            }
            Ok(claimed)
        })
    }

    pub fn revalidate_run(&self, run: &RoutineRun) -> Result<()> {
        self.store.transaction(|tx| {
            let entry = entry(tx, &run.routine_id, run.definition_revision)?;
            check_cutover(tx, &entry)?;
            let live = tx.run(&run.id)?.ok_or(StoreError::NotFound)?;
            if live.status != RoutineRunStatus::Preparing {
                return Err(ProjectError::code("STALE_ROUTINE_RUN"));
            }
            self.validate_execution(&entry)
        })
    }

    pub(crate) fn authorize_id(&self, id: &str, actor: &RoutineActor) -> Result<()> {
        self.store
            .transaction(|tx| self.authorize_existing(tx, id, Some(actor)))
    }

    pub fn recover(&self) -> Result<()> {
        self.store.transaction(|tx| {
            for mut run in tx
                .active_runs()?
                .into_iter()
                .filter(|run| run.status != RoutineRunStatus::Queued)
            {
                if run.status == RoutineRunStatus::Preparing {
                    run.status = RoutineRunStatus::Queued;
                } else {
                    run.status = RoutineRunStatus::Blocked;
                    run.reason = Some("ROUTINE_EXECUTION_REQUIRES_RECONCILIATION".into());
                }
                tx.put_run(&run)?;
            }
            Ok(())
        })
    }

    pub fn transition(&self, run: &RoutineRun, now: DateTime<Utc>) -> Result<Routine> {
        self.store.transaction(|tx| {
            let previous = tx.run(&run.id)?.ok_or(StoreError::NotFound)?;
            if previous.routine_id != run.routine_id
                || previous.definition_revision != run.definition_revision
                || !matches!(
                    previous.status,
                    RoutineRunStatus::Preparing
                        | RoutineRunStatus::Running
                        | RoutineRunStatus::WaitingPermission
                        | RoutineRunStatus::WaitingUser
                )
            {
                return Err(ProjectError::code("STALE_ROUTINE_RUN"));
            }
            let mut entry = tx.get(&run.routine_id)?.ok_or(StoreError::NotFound)?;
            tx.put_run(run)?;
            if entry.routine.revision != run.definition_revision {
                return Ok(entry.routine);
            }
            entry.routine.last_run_status = Some(run.status);
            entry.routine.last_run_summary = run.summary.clone().or_else(|| run.reason.clone());
            match run.status {
                RoutineRunStatus::Failed | RoutineRunStatus::TimedOut => {
                    entry.routine.consecutive_failures =
                        entry.routine.consecutive_failures.saturating_add(1);
                    let delay = 1 << (entry.routine.consecutive_failures - 1).min(2);
                    let until = now + TimeDelta::minutes(delay);
                    entry.backoff_until = Some(timestamp(until));
                    entry.routine.next_run_at = schedule(&entry)?.next_after(until).map(timestamp);
                    if entry.routine.consecutive_failures >= 3 {
                        entry.routine.definition.enabled = false;
                        entry.routine.last_run_summary =
                            Some("ROUTINE_AUTO_PAUSED_CONSECUTIVE_FAILURES".into());
                        entry.routine.revision = next_revision(entry.routine.revision)?;
                    }
                }
                RoutineRunStatus::Succeeded => {
                    entry.routine.consecutive_failures = 0;
                    entry.backoff_until = None;
                }
                _ => {}
            }
            if run
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot["consumeOnce"] == true)
                && !matches!(
                    run.status,
                    RoutineRunStatus::Running
                        | RoutineRunStatus::WaitingPermission
                        | RoutineRunStatus::WaitingUser
                )
            {
                if entry.routine.definition.enabled {
                    entry.routine.revision = next_revision(entry.routine.revision)?;
                    entry.routine.definition.enabled = false;
                }
                entry.routine.next_run_at = None;
            }
            tx.put(&entry)?;
            Ok(entry.routine)
        })
    }

    fn write(
        &self,
        operation: &Operation,
        action: impl FnOnce(&RoutineTransaction<'_>) -> Result<Value>,
    ) -> Result<Value> {
        self.write_guarded(operation, |_| Ok(()), action)
    }

    fn write_guarded(
        &self,
        operation: &Operation,
        guard: impl FnOnce(&RoutineTransaction<'_>) -> Result<()>,
        action: impl FnOnce(&RoutineTransaction<'_>) -> Result<Value>,
    ) -> Result<Value> {
        self.store.transaction(|tx| {
            guard(tx)?;
            if let Some(replay) = tx.operation(&operation.key)? {
                return operation.replay(replay);
            }
            let fingerprint = operation.fingerprint()?;
            let receipt = action(tx)?;
            tx.save_operation(
                &operation.key,
                &json!({"fingerprint":fingerprint,"receipt":receipt}),
            )?;
            Ok(receipt)
        })
    }

    fn authorize(
        &self,
        actor: Option<&RoutineActor>,
        definition: &RoutineDefinition,
    ) -> Result<()> {
        actor.map_or(Ok(()), |actor| {
            actor.authorize(&self.home, definition.target_kind, &definition.target_id)
        })
    }

    fn authorize_existing(
        &self,
        tx: &RoutineTransaction<'_>,
        id: &str,
        actor: Option<&RoutineActor>,
    ) -> Result<()> {
        if actor.is_none() {
            return Ok(());
        }
        let entry = tx
            .get(id)?
            .ok_or_else(|| ProjectError::code("ROUTINE_TARGET_FORBIDDEN"))?;
        self.authorize(actor, &entry.routine.definition)
    }

    fn validate_execution(&self, entry: &RoutineEntry) -> Result<()> {
        self.validate(&entry.routine.definition)?;
        if let Some(legacy) = entry.legacy.as_ref()
            && !crate::routine_migration::target_still_bound(
                &self.home,
                legacy,
                &entry.routine.definition.target_id,
            )
        {
            return Err(ProjectError::code("LEGACY_TARGET_UNBOUND"));
        }
        Ok(())
    }

    fn validate(&self, definition: &RoutineDefinition) -> Result<()> {
        validate_text(definition)?;
        let owner = match definition.target_kind {
            RoutineTargetKind::Bot => BotProfileStore::new(&self.home)
                .read(&definition.target_id)
                .filter(|profile| {
                    profile.is_active()
                        && (!profile.is_global()
                            || crate::global_bot_preferences(&self.home)
                                .is_ok_and(|prefs| prefs.visible))
                })
                .map(|profile| profile.workspace_id),
            RoutineTargetKind::GroupChat => GroupChatOrchestrator::new(&self.home)
                .get(&definition.target_id)
                .ok()
                .filter(|group| !group.meta.archived && group.effective_members.len() >= 2)
                .map(|group| group.meta.coordinator_bot_id),
        };
        let owner = owner.ok_or_else(|| ProjectError::code("ROUTINE_TARGET_UNAVAILABLE"))?;
        if definition.output_mode == peer_protocol::routine::RoutineOutputMode::UpdatePage {
            let page = definition
                .target_page_id
                .as_deref()
                .ok_or_else(|| ProjectError::code("ROUTINE_PAGE_REQUIRED"))?;
            crate::pages::PageService::new(&self.home, Some(&owner))
                .document_revision(page)
                .map_err(|_| ProjectError::code("ROUTINE_PAGE_UNAVAILABLE"))?;
        }
        Ok(())
    }
}

fn cutover_complete(tx: &RoutineTransaction<'_>) -> Result<bool> {
    Ok(tx
        .setting(crate::routine_migration::CUTOVER)?
        .is_some_and(|marker| marker["state"] == "complete"))
}

fn check_cutover(tx: &RoutineTransaction<'_>, entry: &RoutineEntry) -> Result<()> {
    if entry.legacy_needs_cutover && !cutover_complete(tx)? {
        return Err(ProjectError::code(
            crate::routine_migration::CUTOVER_REQUIRED,
        ));
    }
    Ok(())
}

fn filter(item: &Value, filters: &Value, key: &str) -> bool {
    filters[key].is_null() || filters[key] == item[key]
}

fn validate_text(definition: &RoutineDefinition) -> Result<()> {
    if definition.name.trim().is_empty()
        || definition.name.chars().count() > 160
        || definition.prompt.trim().is_empty()
        || definition.prompt.len() > 64 * 1024
    {
        return Err(invalid());
    }
    Ok(())
}

// Both the first response and a replay must be usable without consulting the
// live registry. Only the legacy projection can represent an unbound Bot.
fn validate_compatibility_source(raw: &Value, definition: &RoutineDefinition) -> Result<()> {
    instant(raw["createdAt"].as_str().ok_or_else(invalid)?)?;
    if definition.target_kind != RoutineTargetKind::Bot
        || (!definition.target_id.is_empty()
            && !crate::is_valid_workspace_id(&definition.target_id))
    {
        return Err(invalid());
    }
    Ok(())
}

fn initialize_compatibility(row: &mut Value, id: &str, now: DateTime<Utc>) {
    row["automationId"] = json!(id);
    row["version"] = json!(1);
    row["createdAt"] = json!(timestamp(now));
    row["updatedAt"] = row["createdAt"].clone();
    row["status"] = json!(if row["enable"] == true {
        "active"
    } else {
        "draft"
    });
}

fn compatibility_receipt(entry: &RoutineEntry, raw: &Value) -> Value {
    let mut definition = raw.clone();
    definition["nextRunAt"] = json!(entry.routine.next_run_at);
    if let Some(diagnostic) = &entry.diagnostic {
        definition["status"] = json!("paused");
        definition["diagnostic"] = json!(diagnostic);
    }
    json!({"ok":true,"routine":entry.routine,"definition":definition})
}

fn next_revision(revision: u64) -> Result<u64> {
    revision
        .checked_add(1)
        .ok_or_else(|| ProjectError::code("ROUTINE_REVISION_EXHAUSTED"))
}

fn make_run(entry: &RoutineEntry, scheduled: DateTime<Utc>) -> RoutineRun {
    let routine = &entry.routine;
    let mut snapshot = json!({
        "definitionVersion":routine.revision, "name":routine.definition.name,
        "prompt":routine.definition.prompt, "schedule":routine.definition.trigger,
    });
    if let Some(legacy) = &entry.legacy {
        for key in [
            "workspacePath",
            "modelProviderId",
            "schedule",
            "grant",
            "budget",
        ] {
            if let Some(value) = legacy.get(key) {
                snapshot[key] = value.clone();
            }
        }
    }
    RoutineRun {
        id: Uuid::new_v4().to_string(),
        routine_id: routine.id.clone(),
        definition_revision: routine.revision,
        scheduled_for: timestamp(scheduled),
        snapshot: Some(snapshot),
        status: RoutineRunStatus::Queued,
        reason: None,
        summary: None,
        approval_id: None,
        conversation_id: None,
        message_id: None,
        page_id: None,
        page_revision: None,
        retry_of: None,
    }
}

fn target_key(definition: &RoutineDefinition) -> String {
    format!("{:?}:{}", definition.target_kind, definition.target_id)
}

fn schedule(entry: &RoutineEntry) -> Result<RoutineSchedule> {
    if let Some(instant) = entry
        .legacy
        .as_ref()
        .and_then(|legacy| crate::routine_migration::legacy_once(&legacy["schedule"]))
    {
        return Ok(RoutineSchedule::Once(instant));
    }
    RoutineSchedule::compile(
        &entry.routine.definition.trigger,
        instant(&entry.created_at)?,
    )
}

fn timestamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn instant(value: &str) -> Result<DateTime<Utc>> {
    value
        .parse()
        .map_err(|_| ProjectError::code("INVALID_ROUTINE_TIME"))
}

fn delay(now: DateTime<Utc>, due: DateTime<Utc>) -> Duration {
    due.signed_duration_since(now)
        .to_std()
        .unwrap_or_default()
        .min(Duration::from_secs(30))
}

fn invalid() -> ProjectError {
    ProjectError::code("INVALID_ROUTINE")
}

fn string<'a>(params: &'a Value, name: &str) -> Result<&'a str> {
    params[name]
        .as_str()
        .filter(|id| is_valid_input_id(id))
        .ok_or_else(invalid)
}

fn revision(params: &Value) -> Result<u64> {
    params["expectedRevision"].as_u64().ok_or_else(invalid)
}

fn entry(tx: &RoutineTransaction<'_>, id: &str, expected: u64) -> Result<RoutineEntry> {
    let entry = tx.get(id)?.ok_or(StoreError::NotFound)?;
    if entry.routine.revision != expected {
        return Err(ProjectError::new(
            "REVISION_CONFLICT",
            entry.routine.revision.to_string(),
        ));
    }
    if entry.routine.archived {
        return Err(ProjectError::code("ROUTINE_ARCHIVED"));
    }
    Ok(entry)
}

pub(crate) struct RoutineActor(pub(crate) String);

impl RoutineActor {
    pub(crate) fn authorize(
        &self,
        home: &Path,
        kind: RoutineTargetKind,
        target: &str,
    ) -> Result<()> {
        let denied = || ProjectError::code("ROUTINE_TARGET_FORBIDDEN");
        if kind != RoutineTargetKind::Bot {
            return Err(denied());
        }
        let active = |id: &str| {
            BotProfileStore::new(home)
                .read_strict(id)
                .ok()
                .flatten()
                .filter(|p| p.workspace_id == id && p.is_active())
                .filter(|p| {
                    !p.is_global()
                        || crate::global_bot_preferences(home).is_ok_and(|prefs| prefs.visible)
                })
                .filter(|_| {
                    crate::ProjectRegistry::new(home)
                        .get(id)
                        .is_ok_and(|entry| entry.is_some())
                })
        };
        let actor = active(&self.0).ok_or_else(denied)?;
        if target != actor.workspace_id
            && (!actor.is_global() || !active(target).is_some_and(|p| !p.is_global()))
        {
            return Err(denied());
        }
        Ok(())
    }
}
