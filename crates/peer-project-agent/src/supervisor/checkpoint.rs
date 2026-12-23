//! The supervisor consumes transient worker projections. No bound worker is
//! published through the Classic Goal catalog or its index.
use super::*;
use peer_store::matter::{
    MatterStore,
    v10::{DispatchPreparation, WorkerCheckpoint},
};
fn invalid() -> ProjectError {
    ProjectError::code("worker_preparation_conflict")
}
fn fields(value: &Value, names: &[&str]) -> Value {
    Value::Object(
        names
            .iter()
            .filter_map(|k| value.get(k).map(|v| ((*k).into(), v.clone())))
            .collect(),
    )
}
const SELECTION: &[&str] = &[
    "parentConversationId",
    "anchorMessageIds",
    "initialAttemptId",
    "inputId",
    "surface",
    "kind",
    "workerRuntimeSelection",
    "profileId",
    "rosterRevision",
    "modelSelection",
    "resourceTags",
    "requiredCapabilities",
    "priority",
    "executionGeneration",
    "requireIndependentVerifier",
];
pub(super) fn checkpoint(plan: &Value) -> Result<WorkerCheckpoint, ProjectError> {
    let o = &plan["delegationOrigin"];
    let mut resume = fields(o, SELECTION);
    for k in [
        "dependsOn",
        "runtimeAdmission",
        "runtimeSpec",
        "runtimeOverride",
        "contextHandoffPack",
        "memorySnapshotId",
        "supersedes",
        "planApprovalId",
        "workerConversationId",
        "parentCoordinationMaxRounds",
        "isolation",
        "autoRetryCount",
        "activeAttemptId",
        "objectiveId",
        "directHandoff",
        "continueWorkerConversation",
        "followUpPrompt",
        "followUpDirectHandoff",
        "pendingSteerSeq",
        "pendingSteerEpoch",
        "matterWaitEventId",
        "agentWaitMessageId",
        "outputExceededLimit",
        "overflowArtifactRef",
    ] {
        if let Some(v) = o.get(k) {
            resume[k] = v.clone()
        }
    }
    for k in ["originWorkspacePath", "successCriteria", "createdAt"] {
        resume[k] = plan[k].clone()
    }
    resume["instruction"] = plan["goal"].clone();
    let mut progress = fields(
        o,
        &[
            "phase",
            "workerTurnsUsed",
            "workerTurnLimit",
            "lastHeartbeatAt",
            "lastProgressAt",
            "supersededBy",
        ],
    );
    progress["updatedAt"] = plan["updatedAt"].clone();
    progress["runner"] = fields(
        &plan["runner"],
        &[
            "status",
            "blockedReason",
            "waitingOnUser",
            "verifierRuns",
            "startedAt",
            "endedAt",
            "lastHeartbeatAt",
        ],
    );
    progress["taskStatus"] = plan["tasks"][0]["status"].clone();
    progress["evidenceRefs"] = plan["evidenceRefs"].clone();
    progress["failureCode"] = plan["failure"]["code"].clone();
    Ok(WorkerCheckpoint {
        plan_id: plan["planId"].as_str().ok_or_else(invalid)?.into(),
        version: plan["checkpointVersion"].as_u64().unwrap_or(0),
        resume,
        progress,
    })
}
fn project_timestamp(value: &Value) -> Option<String> {
    if let Some(raw) = value.as_str() {
        let trimmed = raw.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    let ms = value.as_i64().filter(|&ms| ms > 0)?;
    let dt = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok()?;
    crate::format_iso(dt)
}
pub(crate) fn project(row: Value) -> Value {
    let resume = &row["resume"];
    let run = &row["run"];
    let progress = &row["progress"];
    let mut origin = resume.clone();
    let selected = row["state"] == "committed";
    let mode = if selected {
        &run["executionMode"]
    } else {
        &resume["executionMode"]
    };
    let phase = match run["state"].as_str() {
        Some("settled") if run["executionOutcome"] == "completed" => "completed",
        Some("settled") => run["hostStatus"].as_str().unwrap_or("settled"),
        Some("unknown") => "awaiting_outcome",
        Some(_) => progress["phase"].as_str().unwrap_or("queued"),
        None => row["state"].as_str().unwrap_or("blocked"),
    };
    let status = match phase {
        "blocked" | "awaiting_outcome" => "paused",
        "approved" | "queued" => "accepted",
        "running" => "executing",
        "result_ready" | "accepted" => "completed",
        other => other,
    };
    if selected {
        origin["requestedContract"] = row["contract"].clone();
    }
    origin["phase"] = json!(phase);
    origin["depth"] = json!(1);
    origin["anchorMessageId"] = resume["anchorMessageIds"][0].clone();
    origin["readOnly"] = json!(mode != "write");
    origin["matterExecutionMode"] = mode.clone();
    origin["matterDispatchOperation"] = row["operation"].clone();
    origin["matterBriefRevision"] = row["revision"].clone();
    origin["attemptNo"] = row["attempt"].clone();
    origin["followUpEpoch"] = row["epoch"].clone();
    for k in ["sessionId", "workspaceId", "matterId"] {
        origin[k] = row[k].clone()
    }
    for k in [
        "workerTurnsUsed",
        "workerTurnLimit",
        "lastHeartbeatAt",
        "lastProgressAt",
        "supersededBy",
    ] {
        if let Some(v) = progress.get(k) {
            origin[k] = v.clone()
        }
    }
    if row["successor"].is_string() {
        origin["supersededBy"] = row["successor"].clone();
    }
    let binding = if selected {
        // The compatibility run document decorates the binding with the
        // cleanup receipt. Revalidate only the original frozen binding.
        row["binding"].clone()
    } else {
        json!({"requestedIsolation":resume["requestedIsolation"],"isolationDiagnostic":row["diagnostic"]})
    };
    let run_state = run["state"].as_str();
    let started_at = (selected && run_state != Some("queued"))
        .then(|| project_timestamp(&run["startedAt"]))
        .flatten();
    let ended_at = (selected && matches!(run_state, Some("settled" | "unknown")))
        .then(|| project_timestamp(&run["endedAt"]))
        .flatten();
    let mut runner = if selected {
        progress["runner"].clone()
    } else {
        json!({"status":phase,"blockedReason":row["diagnostic"]["reasonCode"]})
    };
    if selected {
        if let Some(ts) = started_at.as_deref() {
            runner["startedAt"] = json!(ts);
        } else if let Some(obj) = runner.as_object_mut() {
            obj.remove("startedAt");
        }
        if let Some(ts) = ended_at.as_deref() {
            runner["endedAt"] = json!(ts);
        } else if matches!(run_state, Some("settled" | "unknown")) {
            runner["endedAt"] = Value::Null;
        } else if let Some(obj) = runner.as_object_mut() {
            obj.remove("endedAt");
        }
    }
    if matches!(run_state, Some("settled" | "unknown")) {
        runner["status"] = json!(status);
        if run["state"] == "unknown" {
            origin["runtimeOutcome"] = json!("unknown");
        }
    }
    let approval = resume["approvalRequired"] == true || resume["planApprovalId"].is_string();
    let mut plan = json!({"planId":row["planId"],"conversationId":row["sessionId"],"title":row["title"],"goal":resume["instruction"],
        "createdAt":resume["createdAt"],"updatedAt":progress.get("updatedAt").unwrap_or(&resume["createdAt"]),
        "originWorkspacePath":resume["originWorkspacePath"],"targetWorkspacePath":binding["executionRoot"],
        "delegationOrigin":origin,"deliveryBinding":binding,"runner":runner,"status":status,
        "workflowKind":if approval {"plan_approval"}else{"goal_self_driven"},
        "successCriteria":resume["successCriteria"],"evidenceRefs":progress["evidenceRefs"],"version":row["version"],
        "tasks":[{"taskId":"task-1","title":row["title"],"status":progress["taskStatus"],"evidenceRefs":progress["evidenceRefs"]}],
        "preparationAttempt":row["attempt"],"checkpointVersion":row["version"],"checkpointRun":row["runId"]});
    let mut execution = serde_json::Map::new();
    if let Some(ts) = started_at {
        execution.insert("startedAt".into(), json!(ts));
    }
    if let Some(ts) = ended_at {
        execution.insert("endedAt".into(), json!(ts));
    }
    if !execution.is_empty() {
        plan["sessionExecution"] = Value::Object(execution);
    }
    if run["state"] == "settled"
        && run["executionOutcome"] == "completed"
        && run["resultId"].is_string()
    {
        plan["tasks"][0]["status"] = json!("completed");
    }
    plan["workerResultRevision"] = run["resultRevision"].clone();
    plan["workerResultAt"] = run["resultAt"].clone();
    if run["state"] == "settled"
        && run["acceptance"]["resultRevision"].is_string()
        && run["acceptance"]["resultRevision"] == run["resultRevision"]
    {
        plan["resultAcceptance"] = run["acceptance"].clone();
        plan["delegationOrigin"]["phase"] = json!("accepted");
    }
    if row["verification"].is_object() {
        let mut check = row["verification"].clone();
        plan["reviewRevision"] = row["reviewRevision"].clone();
        plan["resultId"] = row["resultId"].clone();
        plan["delegationOrigin"]["independentVerifier"] = run["verificationStatus"].clone();
        if let Some(delivery_review) = check
            .as_object_mut()
            .and_then(|o| o.remove("deliveryReview"))
            .filter(Value::is_object)
        {
            plan["deliveryReview"] = delivery_review;
        }
        if let Some(criterion_results) = check
            .as_object_mut()
            .and_then(|o| o.remove("criterionResults"))
            .filter(Value::is_array)
        {
            plan["criterionResults"] = criterion_results;
        }
        if let Some(receipt) = check
            .as_object_mut()
            .and_then(|o| o.remove("verifierReceipt"))
            && receipt["verifierRunId"].is_string()
        {
            if let Some(verifier) = receipt["verifierConversationId"].as_str() {
                plan["delegationOrigin"]["verifierConversationId"] = json!(verifier);
            }
            let runs = &mut plan["runner"]["verifierRuns"];
            if !runs.is_array() {
                *runs = json!([]);
            }
            if let Some(list) = runs.as_array_mut() {
                if let Some(slot) = list
                    .iter_mut()
                    .find(|r| r["verifierRunId"] == receipt["verifierRunId"])
                {
                    *slot = receipt.clone();
                } else {
                    list.push(receipt.clone());
                }
            }
            let passed = match run["verificationStatus"].as_str() {
                Some("passed") => Some(true),
                Some("rejected") => Some(false),
                _ => None,
            };
            plan["verificationReport"] = json!({"passed":passed,"summary":receipt["summary"],"error":receipt["error"],"evidenceRefs":receipt["report"]["evidenceRefs"],"failedCriteria":receipt["report"]["failedCriteria"]});
        }
        plan["verificationV2"] = check;
    }
    if let Some(code) = run["failureCode"].as_str().filter(|_| phase == "failed") {
        plan["failure"] = json!({"code":code});
    }
    if let Some(saved) = run.get("worktreeLifecycle") {
        // Untrusted or obsolete snapshots confer no cleanup authority.
        // Mutation paths reload and validate the current resource revision.
        if super::worktree_lifecycle::project_lifecycle(&mut plan, saved).is_err() {
            plan["worktreeCleanup"] =
                json!({"status":"blocked","reason":"worktree_cleanup_reconciliation_required"});
        }
    }
    plan
}
pub(crate) fn worker_store(home: &Path) -> MatterStore {
    MatterStore::new(home).with_registration(|home, w| {
        crate::BotProfileStore::new(home)
            .read(w)
            .filter(|p| p.is_active() && p.workspace_id == w)
            .and_then(|p| p.registration_id)
    })
}
pub(crate) fn worker_projection(home: &Path, plan: &str) -> Result<Value, ProjectError> {
    worker_store(home)
        .worker_inventory(Some(plan))
        .map_err(|_| invalid())?
        .into_iter()
        .next()
        .map(project)
        .ok_or_else(|| ProjectError::code("NOT_FOUND"))
}
impl SessionSupervisor {
    pub(super) fn worker_summaries(&self) -> Vec<WorkSessionSummary> {
        worker_store(&self.data_home)
            .worker_inventory(None)
            .unwrap_or_default()
            .into_iter()
            .map(|r| self.summarize(&project(r)))
            .collect()
    }
    pub(super) fn park_question(
        &self,
        plan: &mut Value,
        token: i64,
        call: &str,
        body: &Value,
    ) -> Result<(), ProjectError> {
        plan["delegationOrigin"]["phase"] = json!("waiting_agent");
        plan["runner"]["status"] = json!("blocked");
        plan["runner"]["blockedReason"] = json!("waiting_parent_agent");
        let c = checkpoint(plan)?;
        let scope = plan["delegationOrigin"]["workspaceId"]
            .as_str()
            .ok_or_else(invalid)?;
        let run = plan["checkpointRun"].as_str().ok_or_else(invalid)?;
        worker_store(&self.data_home)
            .write(scope, |tx| {
                tx.park_worker_question(run, token, &c, call, body)
            })
            .map_err(|_| ProjectError::code("OUTCOME_UNKNOWN"))
    }
    pub(super) fn write_checkpoint(&self, plan: &Value) -> Result<(), ProjectError> {
        let c = checkpoint(plan)?;
        let scope = plan["delegationOrigin"]["workspaceId"]
            .as_str()
            .ok_or_else(invalid)?;
        let run = plan["checkpointRun"].as_str().ok_or_else(invalid)?;
        worker_store(&self.data_home)
            .write(scope, |tx| tx.checkpoint_worker(run, &c))
            .map_err(|_| invalid())?;
        Ok(())
    }
    pub(super) fn prepare_worker(
        &self,
        plan: &mut Value,
        binding: &crate::matter::RunBinding,
    ) -> Result<(), ProjectError> {
        self.prepare_worker_with(plan, binding, || Ok(()))
    }
    pub(super) fn prepare_worker_with(
        &self,
        plan: &mut Value,
        binding: &crate::matter::RunBinding,
        publish_input: impl FnOnce() -> Result<(), ProjectError>,
    ) -> Result<(), ProjectError> {
        let scope = plan["delegationOrigin"]["workspaceId"]
            .as_str()
            .ok_or_else(invalid)?
            .to_owned();
        let session = plan["conversationId"]
            .as_str()
            .ok_or_else(invalid)?
            .to_owned();
        let id = plan["planId"].as_str().ok_or_else(invalid)?.to_owned();
        let attempt = plan["preparationAttempt"].as_u64().unwrap_or(0) + 1;
        let epoch = plan["delegationOrigin"]["followUpEpoch"]
            .as_u64()
            .unwrap_or(0);
        let mut contract = binding
            .requested_contract
            .clone()
            .or_else(|| {
                serde_json::from_value(plan["delegationOrigin"]["requestedContract"].clone()).ok()
            })
            .ok_or_else(invalid)?;
        if attempt > 1 {
            let index = self
                .conversations
                .read_index_snapshot()
                .map_err(|_| invalid())?;
            let messages = self
                .conversations
                .read_indexed_full_messages(&index, &session)
                .map_err(|_| invalid())?
                .ok_or_else(invalid)?;
            let brief = messages
                .iter()
                .find(|m| {
                    m["id"] == format!("brief-{session}")
                        && m["senderKind"] == "task_brief"
                        && m["role"] == "user"
                })
                .ok_or_else(invalid)?;
            plan["goal"] = brief["content"].clone();
        }
        let store = worker_store(&self.data_home);
        let token = store
            .write(&scope, |tx| {
                tx.begin_worker_preparation(DispatchPreparation {
                    matter: &binding.matter_id,
                    operation: &binding.operation_id,
                    session: &session,
                    epoch,
                    attempt,
                    brief_revision: binding.brief_revision,
                })
            })
            .map_err(|_| invalid())?;
        publish_input()?;
        plan["preparationAttempt"] = json!(attempt);
        // Check before entering Git. Once materialization starts an I/O error
        // cannot distinguish a refused checkout from a partially created branch.
        let obstructed = plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"]
            == "preparation_pending"
            && std::fs::symlink_metadata(self.data_home.join("goal-plans/worktrees"))
                .is_ok_and(|m| m.is_file());
        if obstructed {
            worktree::block_binding(
                &mut plan["deliveryBinding"],
                "prepare",
                "worktree_root_obstructed",
            );
            Self::apply_isolation_result(plan);
        }
        let diagnostic = &plan["deliveryBinding"]["isolationDiagnostic"];
        if obstructed || diagnostic["reasonCode"] == "needs-target" {
            let keys = if obstructed {
                vec![]
            } else {
                diagnostic["candidates"]
                    .as_array()
                    .ok_or_else(invalid)?
                    .iter()
                    .map(|v| v["repoKey"].as_str().map(str::to_owned).ok_or_else(invalid))
                    .collect::<Result<Vec<_>, _>>()?
            };
            let mut selection = fields(&plan["delegationOrigin"], SELECTION);
            selection["originWorkspacePath"] = plan["originWorkspacePath"].clone();
            selection["createdAt"] = plan["createdAt"].clone();
            selection["executionMode"] = json!(binding.execution_mode);
            selection["approvalRequired"] = json!(plan["workflowKind"] == "plan_approval");
            selection["requestedIsolation"] = plan["deliveryBinding"]["requestedIsolation"].clone();
            selection["requestedContract"] = json!(contract);
            store
                .write(&scope, |tx| {
                    if obstructed {
                        tx.block_worktree_root(token, &id, &selection)
                    } else {
                        tx.block_target_selection(token, &id, &selection, &keys)
                    }
                })
                .map_err(|_| invalid())?;
            return Ok(());
        }
        if diagnostic["reasonCode"] == "preparation_pending" {
            self.worktrees
                .prepare_bound(&id, &mut plan["deliveryBinding"], false);
            Self::apply_isolation_result(plan);
        }
        let b = &plan["deliveryBinding"];
        if b["isolationDiagnostic"].is_object()
            || !(b["executionIsolation"] == "none"
                || (b["executionIsolation"] == "worktree" && worktree::verify_binding(b)))
        {
            return Err(invalid());
        }
        contract.resolve_binding(b);
        if binding.execution_mode == "read_only_review" {
            contract.kind = "review".into();
        }
        contract
            .validate_delivery(b["executionIsolation"] == "worktree")
            .map_err(|_| invalid())?;
        if plan["status"] == "awaiting_approval" {
            self.open_plan_approval(plan)?;
        }
        let mut run = json!({"sessionId":session,"attemptNo":attempt,"briefRevision":binding.brief_revision,"planId":id,
           "executionMode":binding.execution_mode,"state":"queued","executionContract":contract,"isolation":b["executionIsolation"],
           "git":{"worktreePath":b["worktreePath"],"isolation":b["executionIsolation"],"baseSha":b["baselineCommit"]},"deliveryBinding":b});
        if epoch == 0 {
            run["runId"] = json!(session);
        }
        let c = checkpoint(plan)?;
        let run_key = store
            .write(&scope, |tx| tx.reserve_prepared_worker(token, &run, &c))
            .map_err(|_| invalid())?;
        plan["checkpointRun"] = json!(run_key);
        plan["checkpointVersion"] = json!(1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matter::MatterService;
    use peer_store::matter::v10::{
        DispatchPreparation, Evidence, Fence, HostTermination, MatterKernelV10, Operation, Run,
        TerminationKind, WorkerCheckpoint,
    };

    #[test]
    #[ignore = "manual scale comparison against the pre-index inventory path"]
    fn worker_read_scale() {
        for (workspaces, total) in [(7, 100), (50, 1000)] {
            let home = tempfile::tempdir().unwrap();
            let host = crate::NativeProjectHost::new(home.path(), "scale", Some(1)).unwrap();
            let mut roots = vec![];
            let mut ids = vec![];
            for w in 0..workspaces {
                let workspace = tempfile::tempdir().unwrap();

                let (entry, profile) = host
                    .bind_workspace(workspace.path(), Some("Timestamp Bot"))
                    .unwrap();
                let scope = &entry.workspace_id;
                host.ensure_lease(scope).unwrap();
                let parent = profile.agent_conversation_id.as_deref().unwrap();

                let service = MatterService::new(home.path());
                let create_matter = |op: &str, title: &str| -> String {
                    let opened = service
                        .create_user(
                            scope,
                            op,
                            serde_json::from_value(json!({
                                "title": title,
                                "goal": "Verify real v10 timestamps",
                                "doneMeans": "Done",
                            }))
                            .unwrap(),
                        )
                        .unwrap();
                    opened.receipt["matterId"].as_str().unwrap().to_owned()
                };

                let store = worker_store(home.path());
                let spawned_at = "2026-12-17T10:40:00.000Z";
                let reserve = |matter: &str, plan_id: &str, session_id: &str, op: &str| -> String {
                    let token = store
                        .write(scope, |tx| {
                            tx.begin_worker_preparation(DispatchPreparation {
                                operation: op,
                                matter,
                                session: session_id,
                                epoch: 0,
                                attempt: 1,
                                brief_revision: 1,
                            })
                        })
                        .unwrap();
                    let run = json!({
                        "runId": session_id,
                        "sessionId": session_id,
                        "attemptNo": 1,
                        "briefRevision": 1,
                        "planId": plan_id,
                        "executionMode": "read_only_research",
                        "state": "queued",
                        "isolation": "none",
                        "executionContract": {
                            "execution_mode": "read_only_research",
                            "kind": "research",
                            "isolation": "none",
                            "deliveryContract": "research_report"
                        },
                        "deliveryBinding": {
                            "executionIsolation": "none",
                            "executionRoot": workspace.path().display().to_string()
                        }
                    });
                    let c = WorkerCheckpoint {
                        plan_id: plan_id.to_owned(),
                        version: 0,
                        resume: json!({
                            "createdAt": spawned_at,
                            "parentConversationId": parent,
                            "originWorkspacePath": workspace.path().display().to_string(),
                            "instruction": "x".repeat(32768)
                        }),
                        // Seed stale runner timestamps to prove queued runs never fabricate startedAt/endedAt.
                        progress: json!({
                            "phase": "queued",
                            "updatedAt": spawned_at,
                            "runner": {
                                "status": "queued",
                                "startedAt": "2026-12-17T00:00:00.000Z",
                                "endedAt": "2026-12-17T00:00:05.000Z"
                            },
                            "taskStatus": "pending",
                            "evidenceRefs": []
                        }),
                    };
                    store
                        .write(scope, |tx| tx.reserve_prepared_worker(token, &run, &c))
                        .unwrap()
                };

                for i in (w..total).step_by(workspaces) {
                    let matter = create_matter(&format!("create-{i}"), "Scale");
                    reserve(
                        &matter,
                        &format!("plan-matter-scale-{i}"),
                        &format!("session-{i}"),
                        &format!("op-{i}"),
                    );
                }
                roots.push(workspace);
                ids.push(scope.clone());
            }
            let scope = &ids[0];
            let store = worker_store(home.path());
            for mode in ["baseline", "candidate"] {
                if std::env::var("PEER_SCALE_PATH").is_ok_and(|v| v != mode) {
                    continue;
                }

                println!("BEGIN {workspaces} {total} {mode}");
                let sample = std::env::var_os("PEER_SCALE_HOLD").is_some();
                if sample {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                let start = std::time::Instant::now();
                let old = || host.supervisor().workspace_matter_plans(scope);
                let targets: std::collections::HashMap<String, String> = if mode == "baseline" {
                    old()
                        .into_iter()
                        .map(|p| {
                            (
                                p["delegationOrigin"]["sessionId"].as_str().unwrap().into(),
                                p["delegationOrigin"]["matterId"].as_str().unwrap().into(),
                            )
                        })
                        .collect()
                } else {
                    store.worker_targets(scope).unwrap()
                };
                let wake = start.elapsed();
                assert_eq!(targets.len(), total.div_ceil(workspaces));
                let begin = std::time::Instant::now();
                let index = (mode == "candidate").then(|| store.worker_operations(scope).unwrap());
                for i in 0..8 {
                    let op = format!("unknown-{i}");
                    let found = if let Some(index) = &index {
                        index.contains_key(&op)
                    } else {
                        old()
                            .iter()
                            .any(|p| p["delegationOrigin"]["matterDispatchOperation"] == op)
                    };
                    assert!(!found);
                }
                let dispatch = begin.elapsed();
                let begin = std::time::Instant::now();
                let key = if mode == "baseline" {
                    host.supervisor()
                        .find_plan_by_session(scope, "session-0")
                        .unwrap()["planId"]
                        .clone()
                } else {
                    let id = store
                        .worker_session_plans(scope, "session-0")
                        .unwrap()
                        .pop()
                        .unwrap();
                    host.supervisor().read_plan(&id).unwrap()["planId"].clone()
                };
                assert_eq!(key, "plan-matter-scale-0");
                println!(
                    "END {workspaces} {total} {mode} wake_us={} dispatch8_us={} session_us={} rows={}",
                    wake.as_micros(),
                    dispatch.as_micros(),
                    begin.elapsed().as_micros(),
                    targets.len()
                );
                if sample {
                    std::thread::sleep(std::time::Duration::from_secs(61));
                }
            }
        }
    }

    fn sample_row(state: &str, run: Value, runner: Value) -> Value {
        json!({
            "workspaceId": "ws-1",
            "matterId": "m-1",
            "sessionId": "sess-1",
            "epoch": 0,
            "attempt": 1,
            "operation": "op-1",
            "revision": 1,
            "title": "Sample v10 worker",
            "state": state,
            "runId": "sess-1",
            "planId": "plan-matter-sess-1",
            "version": 1,
            "resume": {
                "parentConversationId": "parent-1",
                "anchorMessageIds": ["msg-1"],
                "createdAt": "2026-12-17T10:40:00.000Z",
                "instruction": "Do work",
                "originWorkspacePath": "/tmp/ws"
            },
            "progress": {
                "phase": "queued",
                "updatedAt": "2026-12-17T10:40:01.000Z",
                "runner": runner,
                "taskStatus": "pending",
                "evidenceRefs": []
            },
            "run": run,
            "binding": {"executionIsolation": "none", "executionRoot": "/tmp/ws"},
            "contract": {"execution_mode": "read_only_research", "isolation": "none", "deliveryContract": "research_report"}
        })
    }

    #[test]
    fn project_normalizes_run_execution_timestamps_across_states_and_formats() {
        let queued = project(sample_row(
            "committed",
            json!({"state": "queued", "executionMode": "read_only_research", "startedAt": 0, "endedAt": -1}),
            json!({"status": "queued", "startedAt": "2026-12-17T00:00:00.000Z", "endedAt": "2026-12-17T00:00:01.000Z"}),
        ));
        assert!(queued["sessionExecution"].is_null());
        assert!(queued["runner"]["startedAt"].is_null());
        assert!(queued["runner"]["endedAt"].is_null());

        let running_ms = project(sample_row(
            "committed",
            json!({"state": "running", "executionMode": "read_only_research", "startedAt": 1_797_504_055_384_i64, "endedAt": null}),
            json!({"status": "running", "endedAt": "2026-12-17T10:41:00.000Z"}),
        ));
        assert_eq!(
            running_ms["sessionExecution"],
            json!({"startedAt": "2026-12-17T10:40:55.384Z"})
        );
        assert_eq!(
            running_ms["runner"]["startedAt"],
            "2026-12-17T10:40:55.384Z"
        );
        assert!(running_ms["runner"]["endedAt"].is_null());

        let settled_ms = project(sample_row(
            "committed",
            json!({"state": "settled", "executionMode": "read_only_research", "executionOutcome": "completed", "startedAt": 1_797_504_055_384_i64, "endedAt": 1_797_504_056_643_i64}),
            json!({"status": "running"}),
        ));
        assert_eq!(
            settled_ms["sessionExecution"],
            json!({"startedAt": "2026-12-17T10:40:55.384Z", "endedAt": "2026-12-17T10:40:56.643Z"})
        );
        assert_eq!(
            settled_ms["runner"]["startedAt"],
            "2026-12-17T10:40:55.384Z"
        );
        assert_eq!(settled_ms["runner"]["endedAt"], "2026-12-17T10:40:56.643Z");

        // Legacy/cancelled-before-start settled run with only endedAt stays honest (no fake startedAt).
        let settled_no_start = project(sample_row(
            "committed",
            json!({"state": "settled", "executionMode": "read_only_research", "hostStatus": "cancelled", "startedAt": null, "endedAt": "2026-12-17T10:40:56.643Z"}),
            json!({"status": "queued"}),
        ));
        assert_eq!(
            settled_no_start["sessionExecution"],
            json!({"endedAt": "2026-12-17T10:40:56.643Z"})
        );
        assert!(settled_no_start["runner"]["startedAt"].is_null());
        assert_eq!(
            settled_no_start["runner"]["endedAt"],
            "2026-12-17T10:40:56.643Z"
        );
    }

    #[test]
    fn v10_sqlite_lifecycle_projects_real_started_and_ended_timestamps_in_list_sessions() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Timestamp Bot"))
            .unwrap();
        let scope = &entry.workspace_id;
        host.ensure_lease(scope).unwrap();
        let parent = profile.agent_conversation_id.as_deref().unwrap();

        let service = MatterService::new(home.path());
        let create_matter = |op: &str, title: &str| -> String {
            let opened = service
                .create_user(
                    scope,
                    op,
                    serde_json::from_value(json!({
                        "title": title,
                        "goal": "Verify real v10 timestamps",
                        "doneMeans": "Done",
                    }))
                    .unwrap(),
                )
                .unwrap();
            opened.receipt["matterId"].as_str().unwrap().to_owned()
        };

        let store = worker_store(home.path());
        let spawned_at = "2026-12-17T10:40:00.000Z";
        let reserve = |matter: &str, plan_id: &str, session_id: &str, op: &str| -> String {
            let token = store
                .write(scope, |tx| {
                    tx.begin_worker_preparation(DispatchPreparation {
                        operation: op,
                        matter,
                        session: session_id,
                        epoch: 0,
                        attempt: 1,
                        brief_revision: 1,
                    })
                })
                .unwrap();
            let run = json!({
                "runId": session_id,
                "sessionId": session_id,
                "attemptNo": 1,
                "briefRevision": 1,
                "planId": plan_id,
                "executionMode": "read_only_research",
                "state": "queued",
                "isolation": "none",
                "executionContract": {
                    "execution_mode": "read_only_research",
                    "kind": "research",
                    "isolation": "none",
                    "deliveryContract": "research_report"
                },
                "deliveryBinding": {
                    "executionIsolation": "none",
                    "executionRoot": workspace.path().display().to_string()
                }
            });
            let c = WorkerCheckpoint {
                plan_id: plan_id.to_owned(),
                version: 0,
                resume: json!({
                    "createdAt": spawned_at,
                    "parentConversationId": parent,
                    "originWorkspacePath": workspace.path().display().to_string(),
                    "instruction": "Check v10 execution timing"
                }),
                // Seed stale runner timestamps to prove queued runs never fabricate startedAt/endedAt.
                progress: json!({
                    "phase": "queued",
                    "updatedAt": spawned_at,
                    "runner": {
                        "status": "queued",
                        "startedAt": "2026-12-17T00:00:00.000Z",
                        "endedAt": "2026-12-17T00:00:05.000Z"
                    },
                    "taskStatus": "pending",
                    "evidenceRefs": []
                }),
            };
            store
                .write(scope, |tx| tx.reserve_prepared_worker(token, &run, &c))
                .unwrap()
        };

        let matter_run = create_matter("create-m1", "Settled timing matter");
        let run_id = reserve(
            &matter_run,
            "plan-matter-v10-timing-1",
            "sess-v10-timing-1",
            "prep-v10-timing-1",
        );

        let expected = store
            .worker_inventory(None)
            .unwrap()
            .into_iter()
            .filter(|r| r["workspaceId"] == *scope)
            .map(|r| {
                (
                    r["sessionId"].as_str().unwrap().to_owned(),
                    r["matterId"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(store.worker_targets(scope).unwrap(), expected);
        assert_eq!(
            store
                .worker_session_plans(scope, "sess-v10-timing-1")
                .unwrap(),
            ["plan-matter-v10-timing-1"]
        );
        assert_eq!(
            store.worker_operations(scope).unwrap()["prep-v10-timing-1"].0,
            matter_run
        );
        assert!(store.worker_targets("unregistered").unwrap().is_empty());

        let find_listed = |sid: &str| -> Value {
            crate::session_projection::list_sessions_projected(
                home.path(),
                Some(scope),
                None,
                None,
                None,
                Some(20),
            )
            .into_iter()
            .find(|row| row["sessionId"] == sid)
            .expect("listed session")
        };

        let validate_projection = || {
            let mut expected = store
                .worker_inventory(None)
                .unwrap()
                .into_iter()
                .filter(|row| row["workspaceId"] == *scope)
                .collect::<Vec<_>>();
            let mut scoped = store.workspace_workers(scope).unwrap();
            for rows in [&mut expected, &mut scoped] {
                rows.sort_by_key(|row| row["planId"].as_str().unwrap().to_owned());
            }
            assert_eq!(scoped, expected);
            for row in &scoped {
                assert_eq!(
                    store
                        .worker_inventory(row["planId"].as_str())
                        .unwrap()
                        .as_slice(),
                    std::slice::from_ref(row)
                );
            }
            assert!(store.workspace_workers("unregistered").unwrap().is_empty());
            let sessions = host.supervisor().list_sessions(scope);
            let projection = host.supervisor().workspace_presence_sessions(scope);
            assert_eq!(sessions.len(), projection.len());
            assert_eq!(
                host.supervisor().has_queued_worker(scope),
                sessions.iter().any(|s| s.status == "queued")
            );
            for full in sessions {
                let narrow = projection
                    .iter()
                    .find(|s| s.session_id == full.session_id)
                    .unwrap();
                assert_eq!(
                    (
                        &narrow.status,
                        &narrow.phase,
                        &narrow.result_accepted_at,
                        narrow.follow_up_epoch
                    ),
                    (
                        &full.status,
                        &full.phase,
                        &full.result_accepted_at,
                        full.follow_up_epoch
                    )
                );
            }
        };
        validate_projection();
        // 1. Queued: spawnedAt is present; startedAt and endedAt must be absent/null.
        let queued = find_listed("sess-v10-timing-1");
        assert_eq!(queued["spawnedAt"], spawned_at);
        assert!(queued.get("startedAt").is_none(), "{queued}");
        assert!(queued.get("endedAt").is_none(), "{queued}");
        let queued_bot = host
            .supervisor()
            .list_bot_sessions(scope)
            .into_iter()
            .find(|s| s.session_id == "sess-v10-timing-1")
            .unwrap();
        assert_eq!(queued_bot.started_at, None);
        assert_eq!(queued_bot.ended_at, None);

        // 2. Running: matter_runs.started_at written by real lease acquisition, ended_at stays NULL.
        let start_ms: i64 = 1_797_504_055_384;
        let expected_start = "2026-12-17T10:40:55.384Z";
        let lease = store
            .acquire_worker_run_lease(scope, &matter_run, "sess-v10-timing-1", 0, start_ms)
            .unwrap();

        // Simulate subsequent checkpoint writes during execution; startedAt must stay intact & monotonic.
        let mut live_plan = host
            .supervisor()
            .read_plan("plan-matter-v10-timing-1")
            .unwrap();
        live_plan["delegationOrigin"]["phase"] = json!("running");
        live_plan["delegationOrigin"]["lastProgressAt"] = json!("2026-12-17T10:40:56.000Z");
        live_plan["updatedAt"] = json!("2026-12-17T10:40:56.000Z");
        live_plan["runner"]["status"] = json!("running");
        host.supervisor().save_plan_json(&live_plan).unwrap();

        let running = find_listed("sess-v10-timing-1");
        assert_eq!(running["startedAt"], expected_start);
        assert!(running.get("endedAt").is_none(), "{running}");
        let running_detail = crate::session_projection::get_session_projected(
            home.path(),
            "sess-v10-timing-1",
            None,
        )
        .unwrap();
        assert_eq!(running_detail["startedAt"], expected_start);
        assert!(running_detail.get("endedAt").is_none());
        let running_bot = host
            .supervisor()
            .list_bot_sessions(scope)
            .into_iter()
            .find(|s| s.session_id == "sess-v10-timing-1")
            .unwrap();
        assert_eq!(running_bot.started_at.as_deref(), Some(expected_start));
        assert_eq!(running_bot.ended_at, None);

        // 3. Settled: matter_runs.ended_at written by real kernel settlement.
        let end_ms: i64 = 1_797_504_056_643;
        let expected_end = "2026-12-17T10:40:56.643Z";
        let mut kernel = MatterKernelV10::open_live(home.path()).unwrap();
        let writer_gen = kernel
            .workspace_writer_state(scope)
            .unwrap()
            .unwrap()
            .generation;
        let settle_fence = Fence {
            workspace: scope,
            owner: host.host_id(),
            generation: writer_gen,
            now: end_ms,
        };
        kernel
            .settle_run(
                Operation {
                    fence: settle_fence,
                    key: "settle-v10-timing-1",
                },
                Run {
                    matter: &matter_run,
                    run: &run_id,
                    epoch: 0,
                    version: 2,
                },
                Evidence {
                    report_digest: &"a".repeat(64),
                    commit: None,
                    evidence_refs: vec!["report://v10-timing".into()],
                    outcome: "completed",
                    lease_token: lease.fencing_token,
                },
            )
            .unwrap();

        let settled = find_listed("sess-v10-timing-1");
        assert_eq!(settled["startedAt"], expected_start);
        assert_eq!(settled["endedAt"], expected_end);
        let parsed_start = crate::parse_iso_ms(settled["startedAt"].as_str().unwrap()).unwrap();
        let parsed_end = crate::parse_iso_ms(settled["endedAt"].as_str().unwrap()).unwrap();
        assert_eq!(parsed_end - parsed_start, end_ms - start_ms);
        let settled_bot = host
            .supervisor()
            .list_bot_sessions(scope)
            .into_iter()
            .find(|s| s.session_id == "sess-v10-timing-1")
            .unwrap();
        assert_eq!(settled_bot.started_at.as_deref(), Some(expected_start));
        assert_eq!(settled_bot.ended_at.as_deref(), Some(expected_end));

        // 4. Cancelled while still queued (started_at IS NULL, ended_at > 0): startedAt stays null.
        let matter_cancel = create_matter("create-m2", "Cancelled-before-start matter");
        let cancel_run_id = reserve(
            &matter_cancel,
            "plan-matter-v10-cancel-1",
            "sess-v10-cancel-1",
            "prep-v10-cancel-1",
        );
        let cancel_ms: i64 = 1_797_504_060_125;
        let expected_cancel_end = "2026-12-17T10:41:00.125Z";
        let cancel_fence = Fence {
            workspace: scope,
            owner: host.host_id(),
            generation: writer_gen,
            now: cancel_ms,
        };
        let digest = "b".repeat(64);
        let proof = HostTermination {
            session: "sess-v10-cancel-1",
            attempt: 1,
            kind: TerminationKind::QueueCancelled,
            failure_code: None,
            checkout_failure: None,
            receipt_digest: &digest,
        };
        let cancel_run = Run {
            matter: &matter_cancel,
            run: &cancel_run_id,
            epoch: 0,
            version: 1,
        };
        kernel
            .record_termination(
                Operation {
                    fence: cancel_fence,
                    key: "term-v10-cancel-1",
                },
                cancel_run,
                proof,
            )
            .unwrap();
        kernel
            .terminate_without_report(
                Operation {
                    fence: cancel_fence,
                    key: "apply-v10-cancel-1",
                },
                cancel_run,
                "term-v10-cancel-1",
                proof,
            )
            .unwrap();

        validate_projection();
        let cancelled = find_listed("sess-v10-cancel-1");
        assert!(cancelled.get("startedAt").is_none(), "{cancelled}");
        assert_eq!(cancelled["endedAt"], expected_cancel_end);
    }
}
