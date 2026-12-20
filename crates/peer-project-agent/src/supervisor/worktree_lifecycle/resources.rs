//! Only the resource snapshot is mutable during cleanup. A card receipt also
//! requires the current business writer and is committed before claim release.
use super::*;
use peer_store::matter::v10 as db;

const FIELDS: &[&str] = &[
    "worktreeOperation",
    "worktreeOperationHistory",
    "worktreeCleanup",
    "worktreeWriteRecovery",
    "deliveryHandoff",
    "handoffOperations",
    "handoffRepair",
    "externalClosure",
];
const AUTH_FIELDS: &[&str] = &[
    "handoffAuthorizedAt",
    "handoffAuthorizedTargetTip",
    "handoffDeferredAt",
];
fn conflict() -> ProjectError {
    ProjectError::code("worktree_cleanup_reconciliation_required")
}
fn text(v: &Value) -> Result<&str, ProjectError> {
    v.as_str().filter(|s| !s.is_empty()).ok_or_else(conflict)
}
pub(in crate::supervisor) fn project_lifecycle(
    plan: &mut Value,
    saved: &Value,
) -> Result<(), ProjectError> {
    if saved["generation"] != operation_generation(plan)
        || saved["binding"] != sha256_json(&plan["deliveryBinding"])
    {
        return Err(conflict());
    }
    for key in FIELDS {
        plan[*key] = saved[*key].clone();
    }
    let recovery = &saved["worktreeWriteRecovery"];
    if saved["worktreeCleanup"]["status"] == "cleaned"
        && recovery["disposition"] == "discard"
        && recovery["priorExecutionGeneration"] == plan["delegationOrigin"]["executionGeneration"]
        && recovery["priorBlockedReason"] == "worktree_write_reconciliation_required"
        && plan["runner"]["blockedReason"] == recovery["priorBlockedReason"]
    {
        plan["runner"]["blockedReason"] = Value::Null;
    }
    for key in AUTH_FIELDS {
        plan["delegationOrigin"][*key] = saved[*key].clone();
    }
    Ok(())
}
struct Snapshot {
    kernel: db::MatterKernelV10,
    authority: db::RunAuthorityRecord,
    revision: i64,
    data: Value,
}
impl SessionSupervisor {
    fn resource_snapshot(&self, plan: &Value) -> Result<Snapshot, ProjectError> {
        let origin = &plan["delegationOrigin"];
        let w = text(&origin["workspaceId"])?;
        let bot = self
            .profiles
            .read_strict(w)?
            .filter(|p| p.is_active() && p.workspace_id == w)
            .and_then(|p| p.registration_id)
            .ok_or_else(conflict)?;
        let k = db::MatterKernelV10::open_live(&self.data_home).map_err(|_| conflict())?;
        let epoch = origin["followUpEpoch"].as_i64().unwrap_or(0);
        let attempt = origin["attemptNo"].as_i64().unwrap_or(1);
        let auth = k
            .resolve_run_authority(w, text(&origin["sessionId"])?, epoch, attempt)
            .map_err(|_| conflict())?
            .ok_or_else(conflict)?;
        if auth.matter.owner_bot_id != bot
            || auth.run.matter_id != origin["matterId"]
            || origin["matterBriefRevision"] != auth.run.brief_revision
        {
            return Err(conflict());
        }
        let ctx = k
            .read_task_turn_context(w, &auth.run.matter_id, &auth.run.run_id, epoch, None, 0)
            .map_err(|_| conflict())?;
        let (revision, data) = match ctx.resources {
            Some(r) => (
                r.resource_revision,
                serde_json::from_str(&r.resource_json).map_err(|_| conflict())?,
            ),
            None => (0, json!({})),
        };
        if !data.is_object() {
            return Err(conflict());
        }
        Ok(Snapshot {
            kernel: k,
            authority: ctx.authority,
            revision,
            data,
        })
    }

    pub(super) fn load_worktree_state(&self, plan: &mut Value) -> Result<(), ProjectError> {
        if !plan["delegationOrigin"]["matterId"].is_string() {
            return Ok(());
        }
        let snapshot = self.resource_snapshot(plan)?;
        if let Some(saved) = snapshot.data.get("worktreeLifecycle") {
            project_lifecycle(plan, saved)?;
        }
        plan["worktreeResourceRevision"] = json!(snapshot.revision);
        Ok(())
    }

    pub(super) fn persist_worktree_state(
        &self,
        plan: &mut Value,
        card: Option<&str>,
    ) -> Result<(), ProjectError> {
        if !plan["delegationOrigin"]["matterId"].is_string() {
            return self.write_plan(plan);
        }
        let Snapshot {
            mut kernel,
            authority,
            revision,
            mut data,
        } = self.resource_snapshot(plan)?;
        if plan["worktreeResourceRevision"].as_i64().unwrap_or(0) != revision {
            return Err(conflict());
        }
        let saved = lifecycle_snapshot(plan);
        data["worktreeLifecycle"] = saved;
        let operation = &plan["worktreeOperation"];
        let last = plan["worktreeOperationHistory"]
            .as_array()
            .and_then(|a| a.last());
        let reference = operation["operationId"]
            .as_str()
            .or_else(|| last?["operationId"].as_str())
            .unwrap_or("worktree");
        let state = match plan["worktreeCleanup"]["status"].as_str() {
            Some("cleaned") => "cleaned",
            Some("reconciling") => "unknown",
            _ if operation.is_object() => "claimed",
            Some("blocked") => "blocked",
            _ => "live",
        };
        let r = &authority.run;
        if let Some(key) = card.or_else(|| operation["cardOperationId"].as_str()) {
            let w = &r.scope;
            let hub = self.parent_coordination.as_ref().ok_or_else(conflict)?;
            let epoch = hub.lease_epoch(w).ok_or_else(conflict)?;
            let owner = hub.lease_owner(w, &epoch).ok_or_else(conflict)?;
            let now = chrono::Utc::now().timestamp_millis();
            let writer = kernel
                .workspace_writer_state(w)
                .map_err(|_| conflict())?
                .ok_or_else(conflict)?;
            if writer.owner != owner || writer.lease_until <= now {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            let intent = &plan["handoffOperations"][key];
            let op = db::Operation {
                key,
                fence: db::Fence {
                    workspace: w,
                    owner: &owner,
                    now,
                    generation: writer.generation,
                },
            };
            let run = db::Run {
                matter: &r.matter_id,
                run: &r.run_id,
                version: r.version,
                epoch: r.epoch,
            };
            kernel
                .save_worktree_card(
                    op,
                    db::WorktreeCard {
                        bot: &authority.matter.owner_bot_id,
                        run,
                        request_digest: text(&intent["digest"])?,
                        resource_revision: revision,
                        resource_state: state,
                        resource_data: &data,
                        receipt: intent.get("receipt").filter(|v| v.is_object()),
                    },
                )
                .map_err(|_| conflict())?;
        } else {
            db::MaintenanceWriter::open_live(&self.data_home)
                .and_then(|mut writer| {
                    writer.update_run_resource(&r.run_id, revision, state, reference, &data)
                })
                .map_err(|_| conflict())?;
        }
        plan["worktreeResourceRevision"] = json!(revision + 1);
        Ok(())
    }
}

#[test]
fn bound_gc_and_card_recovery_never_rewrite_goal_plan() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(project.path(), Some("Bot")).unwrap();
    let w = &entry.workspace_id;
    let bot = profile.registration_id.unwrap();
    let mut k = db::MatterKernelV10::open_live(home.path()).unwrap();
    let l = k.register_bot(w, &bot).unwrap();
    host.ensure_lease(w).unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let owner = host.host_id();
    let state = k
        .acquire_or_renew_workspace_lease(
            w,
            owner,
            Some(k.workspace_writer_state(w).unwrap().unwrap().generation),
            now,
            60_000,
        )
        .unwrap();
    let fence = db::Fence {
        workspace: w,
        owner,
        generation: state.generation,
        now,
    };
    let run = db::Run {
        matter: "m",
        run: "r",
        epoch: 0,
        version: 1,
    };
    k.initialize_run(
        db::Operation { fence, key: "init" },
        &l,
        run,
        "s",
        &json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree"}),
        60_000,
    )
    .unwrap();
    let original = json!({"planId":"task","delegationOrigin":{"workspaceId":w,"sessionId":"s","matterId":"m","matterBriefRevision":1,"followUpEpoch":0,"executionGeneration":"e"},"deliveryBinding":{"worktreePath":"fixture"},"updatedAt":"2026-12-01T00:00:00Z"});
    let supervisor = host.supervisor();
    let path = supervisor.plan_file("task");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let bytes = serde_json::to_vec(&original).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let snapshot = || {
        k.read_bot_projection_snapshot(w, &bot, &l, None, 10)
            .unwrap()
            .snapshot_seq
    };
    let before = snapshot();
    let mut current = original.clone();
    supervisor.load_worktree_state(&mut current).unwrap();
    let mut stale = current.clone();
    current["worktreeOperation"] = json!({"operationId":"auto-gc-test"});
    supervisor
        .persist_worktree_state(&mut current, None)
        .unwrap();
    assert!(supervisor.persist_worktree_state(&mut stale, None).is_err());
    assert_eq!(snapshot(), before);
    let mut restart = original.clone();
    supervisor.load_worktree_state(&mut restart).unwrap();
    assert_eq!(restart["worktreeOperation"], current["worktreeOperation"]);
    restart["worktreeOperation"] = Value::Null;
    restart["worktreeCleanup"] = json!({"status":"cleaned"});
    supervisor
        .persist_worktree_state(&mut restart, None)
        .unwrap();
    assert_eq!(snapshot(), before);
    restart["handoffOperations"]["card"] = json!({"digest":"request"});
    restart["worktreeOperation"] = json!({"operationId":"git","cardOperationId":"card"});
    supervisor
        .persist_worktree_state(&mut restart, None)
        .unwrap();
    let receipt = json!({"status":"merged","operationId":"card"});
    restart["handoffOperations"]["card"]["receipt"] = receipt.clone();
    restart["worktreeOperation"]["verifiedReceipt"] = receipt.clone();
    supervisor
        .persist_worktree_state(&mut restart, None)
        .unwrap();
    assert_eq!(snapshot(), before + 1);
    let mut after = original;
    supervisor.load_worktree_state(&mut after).unwrap();
    assert_eq!(after["worktreeOperation"]["verifiedReceipt"], receipt);
    assert_eq!(after["handoffOperations"]["card"]["receipt"], receipt);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

pub(super) fn lifecycle_snapshot(plan: &Value) -> Value {
    let mut saved = json!({"generation":operation_generation(plan),"binding":sha256_json(&plan["deliveryBinding"])});
    for key in FIELDS {
        saved[*key] = plan[*key].clone();
    }
    for key in AUTH_FIELDS {
        saved[*key] = plan["delegationOrigin"][*key].clone();
    }
    saved
}
