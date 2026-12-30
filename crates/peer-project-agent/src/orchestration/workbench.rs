use super::*;
use crate::{
    ProjectError, SessionSupervisor,
    provider::TurnExecutionState,
    worktree::workbench::{Tree, binding_key, ports, store_error},
};
use peer_protocol::orchestration::{
    CONTROL, MAX_SAFE, failure, page_cursor, page_offset, valid_operation,
};
use peer_store::matter::{MatterStore, MatterStoreError, control_ops::Admission};
use serde_json::json;
use std::path::Path;

pub(super) fn before_terminal(
    _tx: &MatterWrite<'_>,
    _id: &str,
    _doc: &Value,
) -> MatterStoreResult<()> {
    Ok(())
}
pub(super) fn after_revision(
    _tx: &MatterWrite<'_>,
    _id: &str,
    _doc: &Value,
) -> MatterStoreResult<()> {
    Ok(())
}
pub(super) fn project_detail(
    tx: &peer_store::matter::DetailSnapshot,
    doc: &mut Value,
) -> MatterStoreResult<()> {
    if tx.fenced() {
        doc["worktreeFenced"] = true.into();
        doc["fencedSessions"] = json!(tx.pending());
    }
    Ok(())
}
pub(crate) fn guard_matter(
    tx: &MatterRead<'_>,
    id: &str,
) -> Result<(), crate::matter::MatterError> {
    check_fence(tx.has_unreconciled_fence(id)?)
}
pub(crate) fn check_fence(blocked: bool) -> Result<(), crate::matter::MatterError> {
    if blocked {
        return Err(crate::matter::MatterError::Rejected("WORKTREE_FENCED"));
    }
    Ok(())
}
pub(crate) fn admit_execution(
    supervisor: &SessionSupervisor,
    workspace: &str,
    session: &str,
) -> Result<(), ProjectError> {
    if let Some(plan) = supervisor.find_plan_by_session(workspace, session) {
        supervisor.authorize_plan(&plan)?;
    }
    Ok(())
}
pub(crate) fn plan_check(id: &str, plan: &Value) -> peer_store::matter::MatterQuery<()> {
    peer_store::matter::MatterQuery::check_plan(
        id,
        plan["delegationOrigin"]["sessionId"]
            .as_str()
            .unwrap_or_default(),
        [
            crate::worktree::workbench::execution_root_key(plan),
            binding_key(plan),
        ]
        .into_iter()
        .flatten()
        .collect(),
    )
}
fn invalid() -> ProjectError {
    ProjectError::code("INVALID_INPUT")
}
fn missing() -> ProjectError {
    ProjectError::code("NOT_FOUND")
}
fn number(p: &Value, key: &str) -> Result<u64, ProjectError> {
    p[key]
        .as_u64()
        .filter(|n| (1..=MAX_SAFE).contains(n))
        .ok_or_else(invalid)
}
fn text<'a>(p: &'a Value, key: &str) -> Result<&'a str, ProjectError> {
    p[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 2048)
        .ok_or_else(invalid)
}
fn page(p: &Value, binding: &Value) -> Result<(usize, usize), ProjectError> {
    let limit = p
        .get("limit")
        .map_or(Some(50), Value::as_u64)
        .filter(|n| (1..=100).contains(n))
        .ok_or_else(invalid)?;
    let cursor = p.get("cursor").map(|_| text(p, "cursor")).transpose()?;
    let offset = page_offset(binding, cursor)
        .filter(|n| *n <= 100_000)
        .ok_or_else(invalid)?;
    Ok((offset as usize, limit as usize))
}
fn paged(
    binding: &Value,
    offset: usize,
    limit: usize,
    rows: impl Iterator<Item = Result<Value, ProjectError>>,
) -> Result<Value, ProjectError> {
    let mut reply = json!({"items":[]});
    let mut bytes = 0;
    for (index, row) in rows.enumerate() {
        let row = row?;
        bytes += row.to_string().len();
        if index == limit || bytes > 44 * 1024 {
            if index == 0 {
                return Err(ProjectError::code("SOURCE_UNAVAILABLE"));
            }
            reply["nextCursor"] = page_cursor(binding, (offset + index) as u64).into();
            break;
        }
        reply["items"].as_array_mut().unwrap().push(row);
    }
    Ok(reply)
}
fn read_events(
    store: &MatterStore,
    ws: &str,
    view: Value,
    p: &Value,
) -> Result<Value, ProjectError> {
    let (.., limit) = page(p, &Value::Null)?;
    let after = p
        .get("afterSeq")
        .map_or(Some(0), Value::as_u64)
        .filter(|n| *n <= MAX_SAFE)
        .ok_or_else(invalid)? as i64;
    let Some(id) = view["matterId"].as_str() else {
        return Ok(json!({"worker":view,"items":[]}));
    };
    let session = text(&view, "sessionId")?;
    store.require(ws,peer_store::matter::MatterQuery::session_events(id,session,after)).map(|(events,latest,artifacts)|{
        let mut out=json!({"worker":view,"items":[]});
        let mut seq=after;
        let mut bytes=0;
        for row in events{
            if row.run_id.as_deref()==Some(session){
                let summary=crate::redact_shell_output(&row.body).chars().take(1024).collect::<String>();
                let event=json!({"seq":row.seq,"kind":row.kind,"summary":summary,"createdAt":row.created_at,"artifactPath":row.artifact_path,"sha256":row.artifact_sha256});
                bytes+=event.to_string().len();
                if bytes>40*1024 || out["items"].as_array().unwrap().len()>=limit{break}
                out["items"].as_array_mut().unwrap().push(event);
            }
            seq=row.seq;
        }
        if seq<latest{out["nextAfterSeq"]=seq.into();}
        if let Some(report)=artifacts.into_iter().find(|r|r.run_id==session&&r.kind=="report"){
            out["report"]=json!({"relativePath":report.relative_path,"sha256":report.sha256,"bytes":report.bytes});
        }
        out
    }).map_err(store_error)
}

struct Request<'a> {
    home: &'a Path,
    supervisor: &'a SessionSupervisor,
    principal: &'a str,
    revision: u64,
    method: &'a str,
    params: &'a Value,
}
impl Request<'_> {
    fn run(&self, state: &mut TurnExecutionState, op: &str) -> Result<Value, ProjectError> {
        let supervisor = self.supervisor;
        let ws = state.workspace_id.clone();
        let p = self.params;
        let principal = self.principal;
        let method = self.method;
        let owner = principal == "owner";
        let service = crate::matter::MatterService::new(self.home);
        let matter = p
            .get("matterId")
            .map(|_| {
                service
                    .resolve_matter_id(&ws, text(p, "matterId")?)
                    .map_err(|e| match e {
                        crate::matter::MatterError::Store(MatterStoreError::NotFound) => missing(),
                        _ => e.project_error(),
                    })
            })
            .transpose()?;
        if method == "project.worktree.handoff_resolve" {
            let id = matter.ok_or_else(invalid)?;
            if !owner
                && state
                    .matter
                    .target
                    .as_ref()
                    .is_some_and(|(target, _)| *target != id)
            {
                return Err(ProjectError::code("FORBIDDEN"));
            }
            return super::handoff::resolve(supervisor, self.home, &ws, &id, p, op, self.revision);
        }
        if method == "project.matter.spec_write" {
            let id = matter.ok_or_else(invalid)?;
            if !owner
                && state
                    .matter
                    .target
                    .as_ref()
                    .is_some_and(|(target, _)| *target != id)
            {
                return Err(ProjectError::code("FORBIDDEN"));
            }
            let result = service
                .revise_spec(&ws, &id, op, p, owner)
                .map_err(|e| match e {
                    crate::matter::MatterError::Store(err) => store_error(err),
                    _ => e.project_error(),
                })?;
            if !owner {
                state.matter.target = Some((id, number(&result, "revision")?));
                state.matter_changes.push(result.clone());
            }
            return Ok(result);
        }
        if method == "project.worker.start" {
            let mut args = p.clone();
            args["matterId"] = json!(matter.ok_or_else(invalid)?);
            args["operationId"] = op.into();
            let result = service
                .start_existing_worker(supervisor, state, &args, owner)
                .map_err(|e| match e {
                    crate::matter::MatterError::Store(err) => store_error(err),
                    crate::matter::MatterError::Rejected("MATTER_CLOSED") => {
                        ProjectError::code("ALREADY_TERMINAL")
                    }
                    _ => e.project_error(),
                })?;
            let session = text(&result["run"], "sessionId")
                .map_err(|_| ProjectError::code("OUTCOME_UNKNOWN"))?;
            let plan = supervisor
                .find_plan_by_session(&ws, session)
                .ok_or_else(|| ProjectError::code("OUTCOME_UNKNOWN"))?;
            return Ok(
                json!({"worker":supervisor.worker_view(&plan).map_err(|_|ProjectError::code("OUTCOME_UNKNOWN"))?,"matterId":args["matterId"],"revision":result["revision"]}),
            );
        }
        if method == "project.worktree.cleanup_run" {
            if p.get("force").is_some_and(|v| !v.is_boolean()) || p.get("policy").is_some() {
                return Err(invalid());
            }
            text(p, "worktreeId")?;
            number(p, "expectedVersion")?;
            text(p, "previewId")?;
            return supervisor.clean_tree(&ws, principal, self.revision, p, op);
        }
        let _transition = supervisor
            .transition_lock_for_matter()
            .map_err(|e| e.project_error())?;
        let mut plans = supervisor.list_workspace_plans(&ws);
        plans.retain(|plan| {
            plan["delegationOrigin"]["workspaceId"] == ws
                && matter
                    .as_ref()
                    .is_none_or(|id| plan["delegationOrigin"]["matterId"] == *id)
        });
        plans.sort_by(|a, b| a["planId"].as_str().cmp(&b["planId"].as_str()));
        let binding = json!([method, ws, principal, matter]);
        let (offset, limit) = page(p, &binding)?;
        if method.starts_with("project.worker.") {
            let mut views = plans
                .iter()
                .filter(|p| p["delegationOrigin"]["executionGeneration"].is_string())
                .map(|p| supervisor.worker_view(p));
            if method == "project.worker.list" {
                return paged(&binding, offset, limit, views.skip(offset));
            }
            let run = text(p, "runId")?;
            let view = views
                .find(|v| v.as_ref().map_or(true, |v| v["runId"] == run))
                .transpose()?
                .ok_or_else(missing)?;
            drop(_transition);
            return match method {
                "project.worker.get" => Ok(json!({"worker":view})),
                "project.worker.read" => read_events(&MatterStore::new(self.home), &ws, view, p),
                "project.worker.send" => {
                    let body = p["text"]
                        .as_str()
                        .filter(|body| peer_protocol::orchestration::valid_worker_send_text(body))
                        .ok_or_else(invalid)?;
                    if p.get("attachments").is_some_and(|v|v.as_array().is_none_or(|a|!a.is_empty())) {
                        return Err(invalid());
                    }
                    if p.get("ackUnknownRisk") == Some(&json!(true))
                        || p.get("ack_unknown_risk") == Some(&json!(true))
                    {
                        return Err(ProjectError::code("EFFECT_UNKNOWN_REQUIRES_USER_ACK"));
                    }
                    let intent = match p.get("intent").and_then(Value::as_str) {
                        None | Some("followup") => {
                            peer_contract::worker_delivery::WorkerDeliveryIntent::Followup
                        }
                        Some("steer") => {
                            peer_contract::worker_delivery::WorkerDeliveryIntent::Steer
                        }
                        Some("amend") => {
                            peer_contract::worker_delivery::WorkerDeliveryIntent::Amend
                        }
                        Some("supplement") => {
                            peer_contract::worker_delivery::WorkerDeliveryIntent::Supplement
                        }
                        _ => return Err(invalid()),
                    };
                    let target_kind = if view["matterId"].is_string() {
                        peer_contract::worker_delivery::WorkerDeliveryTargetKind::MatterRun
                    } else {
                        peer_contract::worker_delivery::WorkerDeliveryTargetKind::StandaloneWorker
                    };
                    let req = peer_contract::worker_delivery::WorkerSendRequest {
                        workspace_id: ws.clone(),
                        target_kind,
                        // Worker keys name physical runs. Delivery stays at the
                        // logical session and must still match the observed epoch.
                        target_id: text(&view,"sessionId")?.to_owned(),
                        matter_id: view["matterId"].as_str().map(str::to_owned),
                        operation_id: op.to_owned(),
                        text: body.to_owned(),
                        intent: Some(intent),
                        attachments: Vec::new(),
                        expected_epoch: Some(match p.get("expectedEpoch") {
                            Some(epoch)=>epoch.as_u64().ok_or_else(invalid)?,
                            None=>view["followUpEpoch"].as_u64().ok_or_else(invalid)?,
                        }),
                        ack_unknown_risk: None,
                        interrupt_current: None,
                    };
                    let resp = supervisor.deliver_worker_message(
                        &req,
                        if owner {peer_store::matter::v11::DeliverySenderKind::User}
                        else {peer_store::matter::v11::DeliverySenderKind::ParentBot},
                        principal,
                        true,
                    )?;
                    let mut val = serde_json::to_value(&resp)
                        .map_err(|_| ProjectError::code("OUTCOME_UNKNOWN"))?;
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("operationId".into(), json!(req.operation_id));
                        obj.insert("replayed".into(), json!(resp.deduped));
                    }
                    Ok(val)
                }
                "project.worker.stop" | "project.worker.abandon" => {
                    let reason = text(p, "reason")?;
                    if crate::memory_secret_reason(reason).is_some()
                        || crate::redact_shell_output(reason) != reason
                    {
                        return Err(invalid());
                    }
                    if view["fenced"] == true && method == "project.worker.stop" {
                        let session = text(&view, "sessionId")?;
                        return match supervisor.recheck_fence(
                            &ws,
                            session,
                            Some((run, number(p, "expectedVersion")?)),
                        ) {
                            Ok(Some(receipt)) => Ok(receipt),
                            Err(e) if e.code == "OUTCOME_UNKNOWN" => Ok(
                                json!({"worker":view,"exitPending":true,"reason":"stop_not_verified"}),
                            ),
                            Ok(None) => Err(ProjectError::code("VERSION_CONFLICT")),
                            Err(e) => Err(e),
                        };
                    }
                    let worker = supervisor.stop_worker(
                        &ws,
                        &view,
                        number(p, "expectedVersion")?,
                        reason,
                        method.ends_with("abandon"),
                    )?;
                    let mut reply = json!({"worker":worker});
                    if let Some(id) = worker["matterId"].as_str() {
                        let doc = MatterStore::new(self.home)
                            .require(&ws, peer_store::matter::MatterQuery::get(id))
                            .map_err(|_| ProjectError::code("OUTCOME_UNKNOWN"))?;
                        reply["matterId"] = id.into();
                        reply["revision"] = doc["revision"].clone();
                    }
                    Ok(reply)
                }
                _ => Err(invalid()),
            };
        }
        let mut trees = vec![];
        for plan in plans {
            if plan["worktreeCleanup"]["status"] != "cleaned"
                && let Some(binding) = supervisor.index_binding(&plan)?
            {
                trees.push(Tree { binding, plan })
            }
        }
        if matches!(method, "project.worktree.list" | "project.worktree.ps") {
            let rows: Vec<_> = trees.iter().skip(offset).take(limit + 1).collect();
            drop(_transition);
            let ports = ports::snapshot(
                rows.iter()
                    .map(|tree| supervisor.process_group(&tree.plan))
                    .collect(),
            );
            return paged(
                &binding,
                offset,
                limit,
                rows.into_iter()
                    .zip(ports)
                    .map(|(tree, probe)| tree.view(self.home, supervisor, probe)),
            );
        }
        let id = text(p, "worktreeId")?;
        let tree = trees
            .iter()
            .find(|t| t.binding.id == id)
            .ok_or_else(missing)?;
        match method {
            "project.worktree.get" | "project.worktree.ports" => {
                drop(_transition);
                let probe = ports::snapshot(vec![supervisor.process_group(&tree.plan)]).remove(0);
                if method.ends_with("ports") {
                    Ok(probe)
                } else {
                    let mut view = tree.view(self.home, supervisor, probe)?;
                    view["handoff"] = super::handoff::inspect(&tree.plan);
                    Ok(json!({"worktree":view}))
                }
            }
            "project.worktree.ref_add" | "project.worktree.ref_rm" => {
                tree.edit_ref(self.home, &ws, p, method.ends_with("add"))
            }
            "project.worktree.cleanup_preview" => {
                use peer_protocol::orchestration::{CLEANUP_POLICIES, SAFE};
                let policy = p
                    .get("policy")
                    .map_or(Some(SAFE), Value::as_str)
                    .filter(|v| CLEANUP_POLICIES.contains(v))
                    .ok_or_else(invalid)?;
                supervisor.preview_tree(&ws, principal, self.revision, tree, policy)
            }
            _ => Err(invalid()),
        }
    }
    fn respond(
        &self,
        state: &mut TurnExecutionState,
        mutating: bool,
    ) -> Result<Value, ProjectError> {
        let store = MatterStore::new(self.home);
        let ws = state.workspace_id.clone();
        let p = self.params;
        let op = if mutating {
            text(p, "operationId")?
        } else {
            ""
        };
        let internal = format!(
            "workbench-{}",
            crate::sha256_json(&json!([&ws, self.principal, op]))
        );
        let ticket = if mutating {
            if !state.holds_lease {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            if !valid_operation(op) {
                return Err(invalid());
            }
            if self.method == "project.worker.send" {
                // An isolated worker needs its original plan and receiver.
                // Fail before issuing an independently executable control ticket.
                self.supervisor.guard_worker_send(
                    if p["matterId"].is_string() {
                        peer_contract::worker_delivery::WorkerDeliveryTargetKind::MatterRun
                    } else {
                        peer_contract::worker_delivery::WorkerDeliveryTargetKind::StandaloneWorker
                    },
                    &ws,
                    p["matterId"].as_str(),
                    p["runId"].as_str().unwrap_or_default(),
                    p["expectedEpoch"].as_u64(),
                    matches!(p.get("intent").and_then(Value::as_str), None | Some("followup")),
                )?;
            }
            let subject = ["matterId", "runId", "worktreeId"]
                .iter()
                .find_map(|key| p[*key].as_str());
            match store
                .admit_control(&ws, self.principal, op, self.method, subject, p)
                .map_err(store_error)?
            {
                Admission::Replay(mut data) => {
                    // A former client could commit a resumed envelope before
                    // any physical successor existed. Never promote its words
                    // to evidence by returning it as another success.
                    if self.method=="project.worker.send" && data["targetKind"]=="matter_run"
                        && matches!(data["outcome"].as_str(),Some("resumed_in_place"|"continued_with_context_handoff"))
                    {
                        return Err(ProjectError::code("worker_delivery_unconfirmed"));
                    }
                    data["replayed"] = true.into();
                    return Ok(data);
                }
                Admission::Unknown if self.method == "project.worktree.cleanup_run" => {
                    let mut result = self.supervisor.recover_tree_result(
                        &ws,
                        &internal,
                        text(p, "worktreeId")?,
                    )?;
                    result["ok"] = true.into();
                    result["version"] = 1.into();
                    result["operationId"] = op.into();
                    result["replayed"] = true.into();
                    return Ok(result);
                }
                Admission::Unknown => return Err(ProjectError::code("OUTCOME_UNKNOWN")),
                Admission::Execute(ticket) => Some(ticket),
            }
        } else {
            None
        };
        let mut result = match self.run(state, &internal) {
            Ok(v) => v,
            Err(e) => {
                if let Some(ticket) = ticket {
                    let reserved = self.method == "project.worker.start"
                        && store
                            .query(
                                &ws,
                                peer_store::matter::MatterQuery::worker_dispatch_reserved(
                                    &internal,
                                ),
                            )
                            .and_then(|v| v.ok_or(MatterStoreError::Unavailable))
                            .unwrap_or(true);
                    if reserved
                        || (self.method != "project.worker.start" && e.code == "OUTCOME_UNKNOWN")
                    {
                        store.settle_control(ticket, None).map_err(store_error)?;
                        return Err(ProjectError::code("OUTCOME_UNKNOWN"));
                    }
                    store.abort_control(ticket).map_err(store_error)?;
                }
                return Err(e);
            }
        };
        if result["ok"].is_null() {
            result["ok"] = true.into();
        }
        result["version"] = 1.into();
        if let Some(ticket) = ticket {
            result["operationId"] = op.into();
            result["replayed"] = false.into();
            if self.method == "project.worktree.cleanup_run"
                && result["targets"][0]["status"] == "blocked"
            {
                store.abort_control(ticket).map_err(store_error)?;
            } else {
                store
                    .settle_control(ticket, Some(&result))
                    .map_err(store_error)?;
            }
        }
        if result.to_string().len() > 48 * 1024 {
            return Err(ProjectError::code("SOURCE_UNAVAILABLE"));
        }
        Ok(result)
    }
}
impl SessionSupervisor {
    pub fn owner_workbench(
        &self,
        home: &Path,
        ws: &str,
        revision: u64,
        method: &str,
        p: &Value,
    ) -> Result<Value, Value> {
        let d = CONTROL
            .iter()
            .find(|d| {
                d.rpc == Some(method)
                    && d.availability == peer_protocol::orchestration::Availability::Available
            })
            .ok_or_else(|| failure("UNSUPPORTED_METHOD"))?;
        let entry = crate::ProjectRegistry::new(home)
            .get(ws)
            .ok()
            .flatten()
            .ok_or_else(|| failure("PERMISSION_DENIED"))?;
        let mut state = TurnExecutionState {
            workspace_id: ws.into(),
            workspace_path: entry.real_path.into(),
            holds_lease: true,
            ..Default::default()
        };
        if method == "project.worker.start" {
            let op = text(p, "operationId").map_err(workbench_failure)?;
            state.conversation_id = p["matterId"].as_str().unwrap_or_default().into();
            state.current_input_id = format!("worker-start-{op}");
            state.current_input_anchors = vec![state.current_input_id.clone()];
        }
        Request {
            home,
            supervisor: self,
            principal: "owner",
            revision,
            method,
            params: p,
        }
        .respond(&mut state, d.mutating)
        .map_err(workbench_failure)
    }
}

impl crate::NativeProjectHost {
    /// Owner workbench entrypoint that revalidates and refreshes the held
    /// workspace writer lease before mutating control operations. Never acquires
    /// a lease that this host does not already hold.
    pub fn owner_workbench(
        &self,
        ws: &str,
        revision: u64,
        method: &str,
        p: &Value,
    ) -> Result<Value, Value> {
        let d = CONTROL
            .iter()
            .find(|d| {
                d.rpc == Some(method)
                    && d.availability == peer_protocol::orchestration::Availability::Available
            })
            .ok_or_else(|| failure("UNSUPPORTED_METHOD"))?;
        if d.mutating {
            if !self.holds_lease(ws) {
                return Err(failure("LEASE_REQUIRED"));
            }
            match self.ensure_lease(ws) {
                Ok(crate::LeaseStatus::Acquired { .. }) => {}
                Ok(crate::LeaseStatus::HeldByOther(_)) => {
                    return Err(failure("LEASE_HELD_BY_OTHER"));
                }
                Err(err) => return Err(failure(err.code)),
            }
        }
        self.supervisor()
            .owner_workbench(self.data_home(), ws, revision, method, p)
    }
}

pub(super) fn execute(
    home: &Path,
    supervisor: &SessionSupervisor,
    state: &mut TurnExecutionState,
    tool: peer_runtime::control_mcp::ControlTool,
    args: &Value,
) -> Result<Value, ProjectError> {
    let d = CONTROL
        .iter()
        .find(|d| d.mcp == Some(tool.wire_name()))
        .ok_or_else(invalid)?;
    let policy = peer_store::PolicyStore::new(home)
        .read_existing(&state.workspace_id)
        .map_err(|_| ProjectError::code("PERMISSION_DENIED"))?;
    let mut p = json!({});
    for (k, v) in args.as_object().ok_or_else(invalid)? {
        let mut fields = k.split('_');
        let mut key = fields.next().unwrap_or_default().to_owned();
        for word in fields {
            let mut chars = word.chars();
            key.extend(chars.next().ok_or_else(invalid)?.to_uppercase());
            key.push_str(chars.as_str());
        }
        if matches!(
            k.as_str(),
            "spec_body" | "expected_revision" | "cleanup_worktree"
        ) {
            key = k.clone();
        }
        if k == "runtime_spec" && v.get("instance_id").is_some() && v.get("instanceId").is_some() {
            let mut value = v.clone();
            value.as_object_mut().unwrap().remove("instanceId");
            p[key] = value;
        } else {
            p[key] = v.clone();
        }
    }
    if d.mutating && p.get("operationId").is_none() {
        p["operationId"] = json!(uuid::Uuid::new_v4().to_string());
    }
    let principal = format!("bot:{}:{}", state.workspace_id, state.conversation_id);
    let request = Request {
        home,
        supervisor,
        principal: &principal,
        revision: policy.revision,
        method: d.rpc.ok_or_else(invalid)?,
        params: &p,
    };
    Ok(request
        .respond(state, d.mutating)
        .unwrap_or_else(workbench_failure))
}

fn workbench_failure(e: ProjectError) -> Value {
    let mut v = failure(e.code);
    if e.code == "PROFILE_UNAVAILABLE"
        && let Ok(details) = serde_json::from_str::<Value>(&e.detail)
    {
        v["details"] = details;
    }
    v
}
