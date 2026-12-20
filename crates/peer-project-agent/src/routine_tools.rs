//! Bot-owned Routine actions. The caller and operation key come from the turn.
use crate::{
    CoordinationHub, ProjectError,
    provider::TurnExecutionState,
    routines::{RoutineActor, RoutineService, RoutineToolHooks},
    workspace_index::IndexPage,
};
use peer_protocol::{
    ExecutionResourceScope,
    routine::{RoutineTargetKind, RoutineTrigger},
};
use peer_runtime::{
    CancellationToken,
    capability::{CapabilityError, ProviderPermission},
    providers::{EffectFuture, EffectOutcome, PreparedEffect, ProviderCall},
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub(crate) const CAPABILITIES: [&str; 6] = [
    "local.routine.list",
    "local.routine.create",
    "local.routine.update",
    "local.routine.toggle",
    "local.routine.delete",
    "local.routine.run_now",
];

pub(crate) fn manifests() -> Vec<(String, Value)> {
    let target = json!({"type":"string"});
    let revision = json!({"type":"integer","minimum":1});
    let trigger = json!({"type":"object","description":"{kind: interval, seconds, anchorAt?}; {kind: daily, time: HH:MM, timezone}; {kind: weekly, time: HH:MM, weekdays: [mon, ...], timezone}; {kind: cron, expression, timezone}; or {kind: once, at: RFC3339}."});
    let definition = |patch: bool| {
        json!({
            "type":"object","additionalProperties":false,
            "required": if patch {json!([])} else {json!(["name","prompt","trigger"])},
            "properties":{
                "name":{"type":"string","maxLength":160}, "prompt":{"type":"string"},
                "trigger":trigger, "targetKind":{"enum":["bot"]}, "targetId":target,
                "enabled":{"type":"boolean"},"outputMode":{"enum":["chat_only","silent_on_no_reply","update_page"]},
                "targetPageId":{"type":["string","null"]},
                "misfirePolicy":{"enum":["skip_to_next","run_once_coalesced"]}
            }
        })
    };
    [
        ("list_routines", "List authorized Bot routines and latest and active run status.",
            json!([]), json!({"targetKind":{"enum":["bot"]},"targetId":target,"limit":{"type":"integer","minimum":1,"maximum":20},"cursor":{"type":"string"},"enabled":{"type":"boolean"}})),
        ("create_routine", "Schedule a prompt for yourself, or an active Bot if you are global Peer. Omit targetId to use yourself. Ask-before access reviews this change.",
            json!(["definition"]), json!({"definition":definition(false)})),
        ("update_routine", "Edit an authorized Routine at its current revision. Ask-before access reviews this change.",
            json!(["routineId","expectedRevision","patch"]), json!({"routineId":target,"expectedRevision":revision,"patch":definition(true)})),
        ("toggle_routine", "Enable or pause an authorized Routine at its current revision. Ask-before access reviews this change.",
            json!(["routineId","expectedRevision","enabled"]), json!({"routineId":target,"expectedRevision":revision,"enabled":{"type":"boolean"}})),
        ("delete_routine", "Archive an authorized Routine and preserve run history. Ask-before access reviews this change.",
            json!(["routineId","expectedRevision","confirmed"]), json!({"routineId":target,"expectedRevision":revision,"confirmed":{"type":"boolean"}})),
        ("run_routine_now", "Request a manual run of an authorized Routine at its current revision. Ask-before access reviews this change.",
            json!(["routineId","expectedRevision"]), json!({"routineId":target,"expectedRevision":revision})),
    ]
    .into_iter().zip(CAPABILITIES)
    .map(|((name, description, required, properties), capability)| (name.into(), json!({
        "capabilityId":capability, "displayName":name, "description":description,
        "sideEffectLevel":if capability==CAPABILITIES[0] {"L1"} else {"L2"},
        "modeScopes":["project_agent"],
        "inputSchema":{"type":"object","additionalProperties":false,"required":required,"properties":properties},
    }))).collect()
}

pub(crate) struct RoutineEffect {
    capability: &'static str,
    args: Value,
    home: PathBuf,
    coordination: Arc<CoordinationHub>,
    state: Arc<Mutex<TurnExecutionState>>,
    hooks: RoutineToolHooks,
    epoch: Option<String>,
    preflight_error: Option<ProjectError>,
}

impl RoutineEffect {
    pub(crate) fn prepare(
        capability: &str,
        args: Value,
        home: PathBuf,
        coordination: Arc<CoordinationHub>,
        state: Arc<Mutex<TurnExecutionState>>,
        hooks: RoutineToolHooks,
        epoch: Option<String>,
    ) -> Result<Box<dyn PreparedEffect>, CapabilityError> {
        let capability = CAPABILITIES
            .into_iter()
            .find(|c| *c == capability)
            .ok_or(CapabilityError("tool_not_projected"))?;
        let actor = RoutineActor(
            state
                .lock()
                .map_err(|_| CapabilityError("TURN_UNAVAILABLE"))?
                .workspace_id
                .clone(),
        );
        let preflight_error = (|| {
            actor.authorize(&home, RoutineTargetKind::Bot, &actor.0)?;
            let targets = [&args, &args["definition"], &args["patch"]];
            for target in targets {
                authorize_target(&home, &actor, target)?;
            }
            if let Some(id) = args["routineId"].as_str() {
                RoutineService::new(&home).authorize_id(id, &actor)?;
            }
            Ok(())
        })()
        .err();
        Ok(Box::new(Self {
            capability,
            args,
            home,
            coordination,
            state,
            hooks,
            epoch,
            preflight_error,
        }))
    }

    fn execute(&self, call_id: &str) -> Result<Value, ProjectError> {
        let workspace_id = self
            .state
            .lock()
            .map_err(|_| ProjectError::code("TURN_UNAVAILABLE"))?
            .workspace_id
            .clone();
        if !self
            .epoch
            .as_deref()
            .is_some_and(|epoch| self.coordination.holds_generation(&workspace_id, epoch))
        {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let actor = RoutineActor(workspace_id);
        let service = RoutineService::new(&self.home);
        if self.capability == CAPABILITIES[0] {
            actor.authorize(&self.home, RoutineTargetKind::Bot, &actor.0)?;
            authorize_target(&self.home, &actor, &self.args)?;
            let page = IndexPage {
                limit: Some(self.args["limit"].as_u64().unwrap_or(10).clamp(1, 20) as usize),
                cursor: self.args["cursor"].as_str().map(str::to_owned),
            };
            return service.list_scoped(&self.args, &page, Some(&actor));
        }
        let now = (self.hooks.clock)();
        if self.capability == "local.routine.create" {
            let mut definition = self.args["definition"].clone();
            authorize_target(&self.home, &actor, &definition)?;
            let fields = definition.as_object_mut().ok_or_else(invalid)?;
            fields.entry("targetKind").or_insert(json!("bot"));
            fields.entry("targetId").or_insert(json!(actor.0));
            fields.entry("outputMode").or_insert(json!("chat_only"));
            fields.entry("enabled").or_insert(json!(true));
            fields
                .entry("misfirePolicy")
                .or_insert(json!("run_once_coalesced"));
            definition["trigger"] = json!(trigger(&definition["trigger"])?);
            let definition = serde_json::from_value(definition).map_err(|_| invalid())?;
            return service.create_scoped(call_id, definition, now, Some(&actor));
        }
        let mut request = self.args.clone();
        request["operationId"] = json!(call_id);
        if self.capability == "local.routine.run_now" {
            return service.run_now_scoped(&request, now, Some(&actor));
        }
        if let Some(patch) = request.get_mut("patch") {
            authorize_target(&self.home, &actor, patch)?;
            if let Some(schedule) = patch.get_mut("trigger") {
                *schedule = json!(trigger(schedule)?);
            }
        }
        service.mutate_scoped(
            self.capability.trim_start_matches("local.routine."),
            &request,
            now,
            Some(&actor),
        )
    }
}

impl PreparedEffect for RoutineEffect {
    fn args(&self) -> &Value {
        &self.args
    }

    fn permission(&self) -> ProviderPermission {
        ProviderPermission::ProjectControl
    }

    fn requires_scoped_approval(&self) -> bool {
        self.capability != CAPABILITIES[0] && self.preflight_error.is_none()
    }

    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, CapabilityError> {
        Ok(vec![])
    }

    fn write_scope_facts(&self) -> Option<Value> {
        self.requires_scoped_approval().then(|| {
            json!({
                "kind":"routine",
                "routineId":self.args["routineId"],
                "expectedRevision":self.args["expectedRevision"],
                "definition":self.args["definition"],
                "patch":self.args["patch"],
                "enabled":self.args["enabled"],
            })
        })
    }

    fn start(
        mut self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, CapabilityError> {
        Ok(Box::pin(async move {
            if cancel.is_cancelled() {
                return EffectOutcome::not_dispatched("CANCELLED");
            }
            match self
                .preflight_error
                .take()
                .map_or_else(|| self.execute(call.tool_call_id()), Err)
            {
                Ok(output) => {
                    if let Some(listener) = &self.hooks.changed
                        && let Some((id, revision)) = output["routine"]["id"]
                            .as_str()
                            .zip(output["routine"]["revision"].as_u64())
                            .or_else(|| {
                                output["run"]["routineId"]
                                    .as_str()
                                    .zip(output["run"]["definitionRevision"].as_u64())
                            })
                    {
                        listener(id.to_owned(), revision);
                    }
                    EffectOutcome {
                        status: "success",
                        output,
                        error: None,
                        input_diagnostic: None,
                        ended: true,
                        artifacts: vec![],
                        materialization: None,
                        not_dispatched: false,
                    }
                }
                Err(error) => EffectOutcome {
                    output: json!({"ok":false,"error":error.code,"message":error.detail}),
                    ..EffectOutcome::not_dispatched(error.code)
                },
            }
        }))
    }
}

fn authorize_target(
    home: &std::path::Path,
    actor: &RoutineActor,
    args: &Value,
) -> Result<(), ProjectError> {
    if !args["targetKind"].is_null() && args["targetKind"] != "bot" {
        return Err(ProjectError::code("ROUTINE_TARGET_FORBIDDEN"));
    }
    if let Some(target) = args["targetId"].as_str() {
        actor.authorize(home, RoutineTargetKind::Bot, target)?;
    }
    Ok(())
}

fn invalid() -> ProjectError {
    ProjectError::code("INVALID_ROUTINE_INPUT")
}

fn trigger(input: &Value) -> Result<RoutineTrigger, ProjectError> {
    match input["kind"].as_str() {
        Some("interval") => {
            let mut interval = input.clone();
            interval["kind"] = json!("interval_secs");
            serde_json::from_value(interval).map_err(|_| invalid())
        }
        Some(kind @ ("daily" | "weekly")) => {
            let (hour, minute) = input["time"]
                .as_str()
                .and_then(|t| t.split_once(':'))
                .ok_or_else(invalid)?;
            let hour = hour
                .parse::<u8>()
                .ok()
                .filter(|h| *h < 24)
                .ok_or_else(invalid)?;
            let minute = minute
                .parse::<u8>()
                .ok()
                .filter(|m| *m < 60)
                .ok_or_else(invalid)?;
            let timezone = input["timezone"].as_str().ok_or_else(invalid)?.to_owned();
            let weekdays = if kind == "daily" {
                "*".into()
            } else {
                let days = input["weekdays"]
                    .as_array()
                    .filter(|d| (1..=7).contains(&d.len()))
                    .ok_or_else(invalid)?;
                days.iter()
                    .map(|day| {
                        day.as_str()
                            .filter(|day| {
                                matches!(
                                    *day,
                                    "sun" | "mon" | "tue" | "wed" | "thu" | "fri" | "sat"
                                )
                            })
                            .ok_or_else(invalid)
                    })
                    .collect::<Result<Vec<_>, _>>()?
                    .join(",")
            };
            Ok(RoutineTrigger::Cron {
                expression: format!("{minute} {hour} * * {weekdays}"),
                timezone,
            })
        }
        Some("cron" | "once" | "interval_secs") => {
            serde_json::from_value(input.clone()).map_err(|_| invalid())
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, TimeDelta, Utc};
    use peer_protocol::routine::{RoutineDefinition, RoutineRunStatus};

    #[test]
    fn adr152_g05_schedules_and_scoped_transactions_use_the_same_store() {
        let home = tempfile::tempdir().unwrap();
        let a_path = tempfile::tempdir().unwrap();
        let b_path = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (a, _) = host
            .bind_workspace(a_path.path(), Some("Routine owner"))
            .unwrap();
        let (b, _) = host
            .bind_workspace(b_path.path(), Some("Other owner"))
            .unwrap();
        let peer = host.ensure_global_bot().unwrap();
        let a = RoutineActor(a.workspace_id);
        let b = RoutineActor(b.workspace_id);
        let peer = RoutineActor(peer.workspace_id);
        let service = RoutineService::new(home.path());
        let now: DateTime<Utc> = "2026-12-05T12:00:00Z".parse().unwrap();
        let definition = |owner: &RoutineActor, schedule: Value| -> RoutineDefinition {
            serde_json::from_value(json!({
                "name":"Scheduled inspection","prompt":"Check current status.",
                "targetKind":"bot","targetId":owner.0,
                "trigger":trigger(&schedule).unwrap(),"enabled":true,
                "outputMode":"silent_on_no_reply","misfirePolicy":"run_once_coalesced",
            }))
            .unwrap()
        };
        let schedules = [
            (
                json!({"kind":"interval","seconds":120}),
                "2026-12-05T12:02:00.000Z",
            ),
            (
                json!({"kind":"daily","time":"21:00","timezone":"Asia/Shanghai"}),
                "2026-12-05T13:00:00.000Z",
            ),
            (
                json!({"kind":"weekly","time":"21:00","weekdays":["sun"],"timezone":"Asia/Shanghai"}),
                "2026-12-06T13:00:00.000Z",
            ),
            (
                json!({"kind":"cron","expression":"15 13 * * *","timezone":"UTC"}),
                "2026-12-05T13:15:00.000Z",
            ),
            (
                json!({"kind":"once","at":"2026-12-05T12:00:05Z"}),
                "2026-12-05T12:00:05.000Z",
            ),
        ];
        let mut routines = Vec::new();
        for (i, (schedule, expected)) in schedules.into_iter().enumerate() {
            let def = definition(&a, schedule);
            let operation = format!("native-routine-{i}");
            assert_eq!(
                service
                    .create_scoped(&operation, def.clone(), now, Some(&b))
                    .unwrap_err()
                    .code,
                "ROUTINE_TARGET_FORBIDDEN"
            );
            let created = service
                .create_scoped(&operation, def.clone(), now, Some(&a))
                .unwrap();
            assert_eq!(created["routine"]["nextRunAt"], expected);
            assert_eq!(created["routine"]["revision"], 1);
            assert_eq!(
                service
                    .create_scoped(&operation, def, now, Some(&a))
                    .unwrap(),
                created
            );
            routines.push(created["routine"]["id"].as_str().unwrap().to_owned());
        }
        let foreign = definition(&b, json!({"kind":"daily","time":"23:00","timezone":"UTC"}));
        service
            .create_scoped("peer-other-bot", foreign.clone(), now, Some(&peer))
            .unwrap();
        service
            .create_scoped(
                "peer-self",
                definition(&peer, json!({"kind":"interval","seconds":120})),
                now,
                Some(&peer),
            )
            .unwrap();
        let mut group = foreign;
        group.target_kind = RoutineTargetKind::GroupChat;
        assert_eq!(
            service
                .create_scoped("no-group", group, now, Some(&peer))
                .unwrap_err()
                .code,
            "ROUTINE_TARGET_FORBIDDEN"
        );
        let query = json!({});
        let page = IndexPage {
            cursor: None,
            limit: Some(20),
        };
        assert_eq!(
            service.list_scoped(&query, &page, Some(&a)).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
        assert_eq!(
            service.list_scoped(&query, &page, Some(&b)).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            service.list_scoped(&query, &page, Some(&peer)).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            7
        );

        let id = &routines[0];
        let mut request = json!({"routineId":id,"operationId":"patch-interval","expectedRevision":1,
            "patch":{"name":"Renamed"}});
        assert_eq!(
            service
                .mutate_scoped("update", &request, now, Some(&b))
                .unwrap_err()
                .code,
            "ROUTINE_TARGET_FORBIDDEN"
        );
        let changed = service
            .mutate_scoped("update", &request, now, Some(&a))
            .unwrap();
        assert_eq!(changed["routine"]["revision"], 2);
        request["operationId"] = json!("stale-revision");
        assert_eq!(
            service
                .mutate_scoped("update", &request, now, Some(&a))
                .unwrap_err()
                .code,
            "REVISION_CONFLICT"
        );
        let toggle = json!({"routineId":id,"operationId":"toggle-interval","expectedRevision":2,"enabled":false});
        assert_eq!(
            service
                .mutate_scoped("toggle", &toggle, now, Some(&a))
                .unwrap()["routine"]["enabled"],
            false
        );
        let manual = json!({"routineId":id,"operationId":"manual-interval","expectedRevision":3});
        assert_eq!(
            service
                .run_now_scoped(&manual, now, Some(&b))
                .unwrap_err()
                .code,
            "ROUTINE_TARGET_FORBIDDEN"
        );
        let queued = service.run_now_scoped(&manual, now, Some(&peer)).unwrap();
        assert_eq!(queued["status"], "queued");
        assert_eq!(
            service.run_now_scoped(&manual, now, Some(&peer)).unwrap(),
            queued
        );
        let mut run = service.claim_queued(now).unwrap().pop().unwrap().run;
        run.status = RoutineRunStatus::Succeeded;
        service.transition(&run, now).unwrap();
        let delete = json!({"routineId":id,"operationId":"archive-interval","expectedRevision":3,"confirmed":true});
        assert_eq!(
            service
                .mutate_scoped("delete", &delete, now, Some(&a))
                .unwrap()["routine"]["archived"],
            true
        );
        assert_eq!(
            service.runs(id, &page).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let at = now + TimeDelta::seconds(5);
        let mut once = service.claim_due(at).unwrap().jobs.pop().unwrap().run;
        assert_eq!(once.routine_id, routines[4]);
        once.status = RoutineRunStatus::Succeeded;
        let finished = service.transition(&once, at).unwrap();
        assert!(!finished.definition.enabled);
        assert_eq!(finished.revision, 2);
        let restarted = RoutineService::new(home.path());
        restarted.recover().unwrap();
        assert!(restarted.claim_due(at).unwrap().jobs.is_empty());
        assert_eq!(
            restarted.runs(&once.routine_id, &page).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
}
