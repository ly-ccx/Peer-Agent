use super::*;
use std::fs::{File, OpenOptions};

#[cfg(test)]
thread_local! { pub(super) static INTERRUPT:std::cell::Cell<&'static str>=const{std::cell::Cell::new("")}; }

pub(super) fn checkpoint(phase: &str) -> Result<()> {
    #[cfg(test)]
    if INTERRUPT.get() == phase {
        INTERRUPT.set("");
        return Err(MatterError::Rejected("simulated_restart"));
    }
    let _ = phase;
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Upgrade {
    execution_mode: ExecutionMode,
    isolation: Isolation,
    target_repo: Option<String>,
    base_ref: Option<String>,
}

pub(super) struct Activation<'a> {
    pub(super) fingerprint: &'a Value,
    pub(super) pack: &'a Value,
    pub(super) new_root: bool,
}

pub(super) struct SuccessorLock(File);
impl Drop for SuccessorLock {
    fn drop(&mut self) {
        // A concurrent process launch may temporarily hold a duplicate file
        // descriptor on Unix. Release explicitly before closing our handle.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

impl MatterService {
    // The OS lock only serializes recovery of the same operation. The durable
    // old-run CAS is still mandatory and is never cleared on an uncertain stop.
    pub(super) fn successor_guard(&self, scope: &str, id: &str) -> Result<SuccessorLock> {
        let key = crate::sha256_json(&json!([scope, id]));
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.home.join(format!("handoff-{key}.lock")))
            .map_err(|_| MatterStoreError::Unavailable)?;
        fs2::FileExt::try_lock_exclusive(&file)
            .map_err(|_| MatterError::Rejected("handoff_pending"))?;
        Ok(SuccessorLock(file))
    }

    /// Only the owner adapter has access to a NativeProjectHost. Wire fields
    /// on handoff_run never authorize a new grant.
    pub fn upgrade_request(
        &self,
        host: &crate::NativeProjectHost,
        scope: &str,
        args: &Value,
    ) -> Result<Value> {
        if !host.holds_lease(scope)
            || host.data_home() != self.home
            || !args["upgrade_request"].is_object()
        {
            return Err(MatterError::Rejected("owner_lease_required"));
        }
        let entry = host
            .registry()
            .get(scope)
            .map_err(MatterError::RuntimeRejected)?
            .ok_or(MatterStoreError::NotFound)?;
        let main = host
            .profiles()
            .read(scope)
            .and_then(|p| p.agent_conversation_id)
            .ok_or(MatterStoreError::NotFound)?;
        let turn = LiveDispatch {
            scope,
            workspace: Path::new(&entry.real_path),
            conversation_id: &main,
            anchors: &[],
            holds_lease: true,
        };
        self.handoff_inner(host.supervisor(), &turn, args, true)
    }

    pub(super) fn upgrade_contract(
        &self,
        supervisor: &crate::SessionSupervisor,
        turn: &LiveDispatch<'_>,
        args: &Value,
        previous: &str,
        parent: &ExecutionContract,
    ) -> Result<(ValidatedContract, String, Option<String>)> {
        let request: Upgrade = parse(args["upgrade_request"].clone())?;
        if !parent.read_only
            || request.execution_mode != ExecutionMode::Write
            || request.isolation != Isolation::Worktree
            || args.get("narrow").is_some()
        {
            return Err(MatterError::Rejected("invalid_upgrade"));
        }
        let runtime = args
            .get("targetRuntime")
            .filter(|v| !v.is_null())
            .cloned()
            .map(parse)
            .transpose()?;
        let repo = supervisor
            .admit_matter_dispatch(
                (turn.scope, turn.workspace),
                "worktree",
                false,
                (request.target_repo.as_deref(), request.base_ref.as_deref()),
                runtime.as_ref(),
            )
            .map_err(MatterError::RuntimeRejected)?
            .ok_or(MatterError::Rejected("needs-target"))?;
        let reference = crate::git_baselines::resolve_dispatch_base(
            &self.home,
            turn.scope,
            Some(&repo),
            request.base_ref.as_deref(),
        );
        let base = crate::worktree::baseline(&turn.workspace.join(&repo), reference.as_deref())
            .map_err(MatterError::Rejected)?;
        let policy = crate::verifier::delegated_access(&self.home, turn.scope)
            .map_err(MatterError::RuntimeRejected)?
            .snapshot()
            .map_err(|_| MatterError::Rejected("permission_unavailable"))?;
        if policy.0 == peer_protocol::LocalAccessLevel::RestrictedLocal {
            return Err(MatterError::Rejected("write_not_authorized"));
        }
        let id = required_text(args, "matterId")?;
        let brief_revision = self
            .store
            .read(turn.scope, |r| r.ok_or(MatterStoreError::NotFound)?.get(id))?["briefRevision"]
            .clone();
        let selection = supervisor
            .resolve_worker_selection(turn.scope, runtime.as_ref(), false)
            .map_err(MatterError::RuntimeRejected)?;
        let profile = crate::BotProfileStore::new(&self.home)
            .read(turn.scope)
            .ok_or(MatterStoreError::NotFound)?;
        let digest = crate::sha256_json(&json!([
            turn.scope,
            args["matterId"],
            previous,
            parent,
            args["operationId"],
            args["brief"],
            args["targetRuntime"],
            repo,
            base,
            reference,
            policy,
            brief_revision,
            profile.model_policy,
            selection.fingerprint,
            selection.manifest_id,
            selection.binding
        ]));
        let mut root = ExecutionContract::root(false, "worktree", &digest)?;
        root.grant_origin = format!("upgrade:{digest}");
        root.target_repo = Some(repo);
        root.base_ref = Some(base);
        Ok((
            build_contract(None, ContractRequest::Dispatch(root), turn.holds_lease)?,
            digest,
            reference,
        ))
    }

    /// Finish the file mirror and the idempotency receipt after SQLite has
    /// activated the successor. Reopening here must never start another Run.
    pub(super) fn finish_activated(
        &self,
        scope: &str,
        id: &str,
        operation: &str,
        fingerprint: &Value,
        pending: &Value,
    ) -> Result<Value> {
        if pending["fingerprint"] != *fingerprint
            || pending["request"]["args"]["operationId"] != operation
        {
            return Err(MatterError::Rejected("handoff_conflict"));
        }
        let previous = required_text(&pending["request"], "previous")?;
        let next = required_text(pending, "next")?;
        let mut closed = self.meta(id, previous);
        if !closed.is_object() {
            return Err(MatterError::Rejected("contract_missing"));
        }
        closed["closed"] = json!(true);
        MatterFiles::new(&self.home)
            .write_run_meta(id, previous, &closed.to_string())
            .map_err(file_error)?;
        let detail = self.get(scope, id, &DetailPage::default())?;
        let pack = &pending["pack"];
        let receipt = json!({"ok":true,"deduped":false,"matterId":id,"runId":next,"sessionId":next,
            "revision":detail["matter"]["revision"],"lifecycleState":detail["matter"]["lifecycleState"],
            "waitingOn":detail["matter"]["waitingOn"],"specArtifact":pack["spec"],"baseSha":pending["baseSha"],
            "handoffBytes":pack.to_string().len(),"handoff":pack});
        let commit = self
            .store
            .mutate(scope, operation, fingerprint, |tx| -> Result<Value> {
                let mut doc = tx.get(id)?;
                if doc["pendingHandoff"] != *pending {
                    return Err(MatterError::Rejected("handoff_conflict"));
                }
                let versions = current_versions(&doc);
                doc.as_object_mut()
                    .ok_or_else(invalid)?
                    .remove("pendingHandoff");
                tx.replace(id, versions, &doc)?;
                Ok(receipt)
            })?;
        Ok(commit.receipt)
    }

    pub(crate) fn resume_handoffs(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
    ) -> Result<Vec<Value>> {
        let pending = self.read(scope, |r| match r {
            Some(r) => Ok(r.pending_handoffs()?),
            None => Ok(vec![]),
        })?;
        if pending.is_empty() {
            return Ok(vec![]);
        }
        let entry = crate::ProjectRegistry::new(&self.home)
            .get(scope)
            .map_err(MatterError::RuntimeRejected)?
            .ok_or(MatterStoreError::NotFound)?;
        let mut recovered = vec![];
        for row in pending {
            let anchors: Vec<String> = parse(row["anchors"].clone())?;
            let turn = LiveDispatch {
                scope,
                workspace: Path::new(&entry.real_path),
                conversation_id: required_text(&row, "conversation")?,
                anchors: &anchors,
                holds_lease: true,
            };
            // Transient admission failures and unknown outcomes leave the
            // persisted intent fenced. Do not impede unrelated Matters.
            if let Ok(receipt) = self.handoff_inner(
                supervisor,
                &turn,
                &row["args"],
                row["ownerApproved"] == true,
            ) {
                recovered.push(receipt)
            }
        }
        Ok(recovered)
    }
    pub(super) fn handoff_inner(
        &self,
        supervisor: &crate::SessionSupervisor,
        turn: &LiveDispatch<'_>,
        args: &Value,
        owner: bool,
    ) -> Result<Value> {
        let id = required_text(args, "matterId")?;
        if !turn.holds_lease {
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        let _guard = self.successor_guard(turn.scope, id)?;
        let coordination_parent = supervisor
            .matter_parent(turn.scope, id, turn.conversation_id)
            .map_err(MatterError::RuntimeRejected)?;
        let operation = required_text(args, "operationId")?;
        validate_key(operation)?;
        let brief = required_text(args, "brief")?;
        validate_artifact_text(brief, "brief")?;
        let runtime_spec = match args.get("targetRuntime").filter(|value| !value.is_null()) {
            Some(value) => Some(
                serde_json::from_value::<peer_protocol::runtime_harness::WorkerRuntimeSpec>(
                    value.clone(),
                )
                .map_err(|_| invalid())?,
            ),
            None => None,
        };
        let fingerprint = if owner {
            json!([
                "upgrade_request",
                id,
                brief,
                args["targetRuntime"],
                args["narrow"],
                args["upgrade_request"],
                args["approvalDigest"]
            ])
        } else {
            json!([
                "handoff-live",
                id,
                brief,
                args["targetRuntime"],
                args["narrow"]
            ])
        };
        if let Some(receipt) = self.replay(turn.scope, operation, &fingerprint)? {
            return Ok(receipt);
        }
        if brief.len() > 3_500 {
            return Err(MatterError::ArtifactTooLarge {
                field: "brief",
                bytes: brief.len() as u64,
                limit: 3_500,
            });
        }
        let doc = self.store.read(turn.scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?.get(id)
        })?;
        if doc["pendingHandoff"]["phase"] == "activated" {
            return self.finish_activated(
                turn.scope,
                id,
                operation,
                &fingerprint,
                &doc["pendingHandoff"],
            );
        }
        let previous = match doc["activeRunId"].as_str().map(str::to_owned) {
            Some(active) => Some(active),
            None => self.read(turn.scope, |read| {
                let run = read
                    .ok_or(MatterStoreError::NotFound)?
                    .runs(id, 0, 1, false)?
                    .pop();
                Ok(run.and_then(|run| run["sessionId"].as_str().map(str::to_owned)))
            })?,
        };
        let Some(previous_id) = previous else {
            return Err(MatterError::Rejected("contract_missing"));
        };
        let Some(plan) = supervisor.find_plan_by_session(turn.scope, &previous_id) else {
            return Err(MatterError::Rejected("contract_missing"));
        };
        let meta = self.meta(id, &previous_id);
        let previous_unknown = self.read(turn.scope, |read| {
            let Some(read) = read else {
                return Ok(false);
            };
            Ok(Self::live_runs_for_session(read, id, &previous_id)?
                .iter()
                .any(|run| run["state"] == "unknown"))
        })?;
        if meta["unknownOutcome"] == true
            || previous_unknown
            || plan["delegationOrigin"]["runtimeOutcome"] == "unknown"
            || plan["status"] == "awaiting_outcome"
            || plan["runner"]["status"] == "awaiting_outcome"
            || plan["delegationOrigin"]["phase"] == "awaiting_outcome"
        {
            return Err(MatterError::Rejected("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"));
        }
        require_active(&doc)?;
        let mut pack = json!({
            "spec": self.artifact(turn.scope, id, "spec"),
            "report": self.artifact(turn.scope, id, "report"),
            "diff": self.artifact(turn.scope, id, "diff"),
        });
        let encoded = serde_json::to_string(&pack).map_err(|_| invalid())?;
        if encoded.len() > HANDOFF_PACK_LIMIT {
            return Err(MatterError::ArtifactTooLarge {
                field: "handoff",
                bytes: encoded.len() as u64,
                limit: HANDOFF_PACK_LIMIT as u64,
            });
        }
        let criteria = crate::matter::execution::criteria_from_brief(&doc)?;
        let assignment = crate::matter::spec_files::specification_brief(
            brief,
            "spec.md",
            pack["spec"]["sha256"].as_str().ok_or_else(invalid)?,
            None,
        );
        let parent: ExecutionContract = serde_json::from_value(
            self.store
                .read(turn.scope, |read| {
                    read.ok_or(MatterStoreError::NotFound)?
                        .execution_contract(&previous_id)
                })?
                .ok_or(MatterError::Rejected("contract_missing"))?,
        )
        .map_err(|_| invalid())?;
        let (contract, reference) = if owner {
            let (candidate, digest, reference) =
                self.upgrade_contract(supervisor, turn, args, &previous_id, &parent)?;
            if args["approvalDigest"].is_null() {
                return Ok(
                    json!({"ok":true,"requiresApproval":true,"matterId":id,"previousRunId":previous_id,
                    "from":parent,"to":candidate.get(),"approvalDigest":digest}),
                );
            }
            if args["approvalDigest"] != digest {
                return Err(MatterError::Rejected("upgrade_approval_stale"));
            }
            (candidate, reference)
        } else {
            let request = if let Some(n) = args.get("narrow") {
                ContractRequest::Narrow {
                    force_read_only: n["force_read_only"].as_bool().ok_or_else(invalid)?,
                    drop_capabilities: serde_json::from_value(n["drop_capabilities"].clone())
                        .map_err(|_| invalid())?,
                }
            } else {
                ContractRequest::Inherit
            };
            (
                build_contract(Some(&parent), request, turn.holds_lease)?,
                plan["deliveryBinding"]["baseRef"]
                    .as_str()
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned),
            )
        };
        let reference = reference.as_deref();
        let c = contract.get();
        let mut payload = Value::Object(Default::default());
        for field in [
            "matterId",
            "operationId",
            "brief",
            "targetRuntime",
            "narrow",
            "upgrade_request",
            "approvalDigest",
        ] {
            if let Some(value) = args.get(field) {
                payload[field] = value.clone();
            }
        }
        let lease = self.store.read(turn.scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?
                .handoff_lease_fence(id, &previous_id)
        })?;
        let request = json!({"args":payload,"lease":lease,"activeRunId":doc["activeRunId"],"previous":previous_id,"anchors":turn.anchors,"conversation":turn.conversation_id,
            "ownerApproved":owner,"briefRevision":doc["briefRevision"],"epoch":plan["delegationOrigin"]["followUpEpoch"],
            "contractDigest":crate::sha256_json(&json!(c))});
        let pending = &doc["pendingHandoff"];
        if pending.is_object() && pending["request"] != request {
            return Err(MatterError::Rejected("handoff_conflict"));
        }
        let current = pending["phase"].as_str().unwrap_or("");
        let preflight = || -> Result<()> {
            if owner
                && self
                    .upgrade_contract(supervisor, turn, args, &previous_id, &parent)?
                    .1
                    != args["approvalDigest"]
            {
                return Err(MatterError::Rejected("upgrade_approval_stale"));
            }
            supervisor
                .admit_matter_dispatch(
                    (turn.scope, turn.workspace),
                    c.isolation.name(),
                    c.read_only,
                    (c.target_repo.as_deref(), reference),
                    runtime_spec.as_ref(),
                )
                .map_err(MatterError::RuntimeRejected)?;
            if let (Some(repo), Some(base)) = (&c.target_repo, &c.base_ref)
                && crate::worktree::baseline(&turn.workspace.join(repo), reference)
                    .ok()
                    .as_ref()
                    != Some(base)
            {
                return Err(MatterError::Rejected("base_changed"));
            }
            Ok(())
        };
        let advance = |expected: &str, phase: &str| -> Result<()> {
            self.store.write(turn.scope, |tx| {
                let mut latest = tx.get(id)?;
                if phase != "abort" {
                    require_active(&latest)?;
                }
                if phase != "abort"
                    && (tx.handoff_lease_fence(id, &previous_id)? != lease
                        || latest["activeRunId"] != doc["activeRunId"]
                        || latest["briefRevision"] != doc["briefRevision"]
                        || Self::live_runs_for_session(tx, id, &previous_id)?
                            .iter()
                            .any(|r| {
                                r["state"] == "unknown"
                                    || r["followUpEpoch"].as_u64().unwrap_or_default()
                                        > plan["delegationOrigin"]["followUpEpoch"]
                                            .as_u64()
                                            .unwrap_or_default()
                            }))
                {
                    return Err(MatterError::Rejected("handoff_changed"));
                }
                let versions = current_versions(&latest);
                if latest["pendingHandoff"]["phase"].as_str().unwrap_or("") != expected
                    || (!expected.is_empty() && latest["pendingHandoff"]["request"] != request)
                {
                    return Err(MatterError::Rejected("handoff_conflict"));
                }
                if phase != "requested"
                    && !(phase == "abort" && expected == "requested")
                    && !tx.advance_successor(&previous_id, operation, phase, None)?
                {
                    return Err(MatterError::Rejected("handoff_conflict"));
                }
                if phase == "abort" {
                    latest
                        .as_object_mut()
                        .ok_or_else(invalid)?
                        .remove("pendingHandoff");
                } else {
                    latest["pendingHandoff"] = json!({"phase":phase,"request":request});
                }
                tx.replace(id, versions, &latest)?;
                Ok(())
            })
        };
        if !matches!(current, "" | "requested" | "prepared" | "stopping_old") {
            return Err(MatterError::Rejected("handoff_conflict"));
        }
        if current.is_empty() {
            advance("", "requested")?;
            checkpoint("requested")?;
        }
        if matches!(current, "" | "requested") {
            if let Err(e) = preflight().and_then(|_| advance("requested", "prepared")) {
                advance("requested", "abort")?;
                return Err(e);
            }
            checkpoint("prepared")?;
        }
        if current != "stopping_old" {
            if let Err(e) = preflight().and_then(|_| advance("prepared", "stopping_old")) {
                advance("prepared", "abort")?;
                return Err(e);
            }
            checkpoint("stopping_old")?;
        } else {
            preflight()?;
        }
        if !matches!(
            crate::supervisor::derive_session_status(&plan).as_str(),
            "cancelled" | "failed" | "superseded"
        ) {
            let stopped = supervisor
                .cancel_session_by_agent(turn.scope, &previous_id, "matter handoff", true)
                .map_err(MatterError::RuntimeRejected)?;
            if !matches!(
                stopped.status.as_str(),
                "cancelled" | "failed" | "interrupted" | "superseded"
            ) {
                return Err(MatterError::Rejected("HANDOFF_BLOCKED_ACTIVE_RUN"));
            }
        }
        let stopped_plan = supervisor
            .find_plan_by_session(turn.scope, &previous_id)
            .ok_or(MatterStoreError::NotFound)?;
        supervisor
            .guard_handoff_plan(&stopped_plan)
            .map_err(MatterError::RuntimeRejected)?;
        checkpoint("stopped")?;
        let existing = supervisor
            .workspace_matter_plans(turn.scope)
            .into_iter()
            .find(|p| {
                let origin = &p["delegationOrigin"];
                origin["matterId"] == id
                    && origin["inputId"] == operation
                    && origin["sessionId"] != previous_id
            })
            .map(|p| supervisor.summarize(&p));
        let summary = if let Some(existing) = existing {
            existing
        } else {
            supervisor
                .spawn_matter_session(
                    crate::SpawnSessionRequest {
                        workspace_id: turn.scope.to_owned(),
                        workspace_path: turn.workspace.to_owned(),
                        parent_conversation_id: coordination_parent,
                        anchor_message_ids: if turn.anchors.is_empty() {
                            vec![operation.to_owned()]
                        } else {
                            turn.anchors.to_vec()
                        },
                        input_id: operation.to_owned(),
                        surface: supervisor.surface_str().to_owned(),
                        title: doc["title"]
                            .as_str()
                            .unwrap_or("Matter handoff")
                            .chars()
                            .take(60)
                            .collect(),
                        brief: assignment,
                        kind: c.kind.clone(),
                        read_only: c.read_only,
                        resource_tags: Vec::new(),
                        required_capabilities: Vec::new(),
                        success_criteria: criteria,
                        priority: "normal".to_owned(),
                        depends_on: Vec::new(),
                        supersedes: Some(previous_id.clone()),
                        objective_id: None,
                        isolation: c.isolation.name().into(),
                        target_repo: c.target_repo.clone(),
                        base_ref: reference.map(str::to_owned),
                        runtime_spec,
                        worker_model_selection: Value::Null,
                    },
                    RunBinding {
                        matter_id: id.to_owned(),
                        operation_id: operation.to_owned(),
                        brief_revision: doc["briefRevision"].as_u64().unwrap_or(1),
                        execution_mode: c.mode(),
                        review_commit: None,
                        context_handoff: None,
                        handoff_commit: None,
                    },
                    false,
                    None,
                )
                .map_err(MatterError::RuntimeRejected)?
        };
        checkpoint("spawned")?;
        let next = supervisor
            .find_plan_by_session(turn.scope, &summary.session_id)
            .ok_or(MatterStoreError::NotFound)?;
        let files = MatterFiles::new(&self.home);
        let written = files
            .write_run_brief(id, &summary.session_id, brief)
            .map_err(file_error)?;
        pack["runBrief"] = pointer("run_brief", &written);
        self.register(
            turn.scope,
            id,
            "run_brief",
            &summary.session_id,
            1,
            &written,
        )?;
        if next["delegationOrigin"]["readOnly"] != c.read_only
            || next["delegationOrigin"]["matterId"] != id
        {
            return Err(MatterError::Rejected("handoff_changed"));
        }
        if owner
            && (next["deliveryBinding"]["baselineCommit"] != json!(c.base_ref)
                || next["deliveryBinding"]["repoKey"] != json!(c.target_repo))
        {
            return Err(MatterError::Rejected("upgrade_approval_stale"));
        }
        self.record_supervised_run(SupervisedRun {
            activation: Some(Activation {
                fingerprint: &fingerprint,
                pack: &pack,
                new_root: owner,
            }),
            contract: &contract,
            scope: turn.scope,
            matter_id: id,
            summary: &summary,
            plan: &next,
            execution_mode: c.mode(),
            operation,
            spec: &written,
            previous: Some(previous_id.clone()),
        })?;
        checkpoint("activated")?;
        let activated = self
            .store
            .read(turn.scope, |r| r.ok_or(MatterStoreError::NotFound)?.get(id))?;
        self.finish_activated(
            turn.scope,
            id,
            operation,
            &fingerprint,
            &activated["pendingHandoff"],
        )
    }
}
