use super::*;
use std::fs::{File, OpenOptions};

// Only a separately authorized write upgrade can strengthen the delivery obligation.
fn upgraded_delivery(
    parent: DeliveryContract,
    requested: Option<&Value>,
    managed_worktree: bool,
) -> Result<DeliveryContract> {
    use DeliveryContract::*;
    let explicit = requested
        .cloned()
        .map(serde_json::from_value::<DeliveryContract>)
        .transpose()
        .map_err(|_| invalid())?;
    match (parent, explicit) {
        (ResearchReport, None) => Ok(if managed_worktree {
            CodePatch
        } else {
            ConditionalFix
        }),
        (_, Some(CodePatch)) => Ok(CodePatch),
        (ResearchReport | ConditionalFix, Some(ConditionalFix)) => Ok(ConditionalFix),
        (contract, None) => Ok(contract),
        _ => Err(MatterError::Rejected("delivery_contract_frozen")),
    }
}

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
    #[serde(default)]
    isolation: Option<String>,
    #[serde(default)]
    workspace_binding: Option<contract::WorkspaceBinding>,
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
    // The OS lock serializes retry admission and successor recovery. The durable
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
            || args.get("upgradeToWrite").is_some()
            || !args["upgrade_request"].is_object()
        {
            return Err(MatterError::Rejected("owner_lease_required"));
        }
        let entry = host
            .registry()
            .get(scope)
            .map_err(MatterError::RuntimeRejected)?
            .ok_or(MatterStoreError::NotFound)?;
        let profile = host
            .profiles()
            .read(scope)
            .ok_or(MatterStoreError::NotFound)?;
        let main = host
            .logical_main(&profile)
            .map_err(MatterError::RuntimeRejected)?;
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
        let delegated = args.get("upgradeToWrite").is_some();
        let request: Upgrade = if delegated {
            let input = &args["upgradeToWrite"];
            Upgrade {
                execution_mode: ExecutionMode::Write,
                isolation: input["isolation"].as_str().map(str::to_owned),
                workspace_binding: input
                    .get("workspaceBinding")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .map(parse)
                    .transpose()?,
                target_repo: input["targetRepo"].as_str().map(str::to_owned),
                base_ref: input["baseRef"].as_str().map(str::to_owned),
            }
        } else {
            parse(args["upgrade_request"].clone())?
        };
        let parsed_iso = match (request.workspace_binding, request.isolation.as_deref()) {
            (Some(contract::WorkspaceBinding::InPlace), _) => Isolation::None,
            (Some(contract::WorkspaceBinding::GitWorktree), _) => Isolation::Worktree,
            (None, Some(raw)) => {
                Isolation::parse_compat(raw).ok_or(MatterError::Rejected("invalid_upgrade"))?
            }
            (None, None) => Isolation::Auto,
        };
        if !parent.read_only
            || request.execution_mode != ExecutionMode::Write
            || args.get("narrow").is_some()
        {
            return Err(MatterError::Rejected("invalid_upgrade"));
        }
        let policy = crate::verifier::delegated_access(&self.home, turn.scope)
            .map_err(MatterError::RuntimeRejected)?
            .snapshot()
            .map_err(|_| MatterError::Rejected("permission_unavailable"))?;
        if policy.0 == peer_protocol::LocalAccessLevel::RestrictedLocal {
            return Err(MatterError::Rejected("write_not_authorized"));
        }
        if delegated
            && !matches!(
                policy.0,
                peer_protocol::LocalAccessLevel::FullLocal
                    | peer_protocol::LocalAccessLevel::SessionLocal
            )
        {
            return Err(MatterError::Rejected("independent_approval_required"));
        }
        let runtime = args
            .get("targetRuntime")
            .filter(|v| !v.is_null())
            .cloned()
            .map(parse)
            .transpose()?;
        let admitted_repo = supervisor
            .admit_matter_dispatch(
                (turn.scope, turn.workspace),
                parsed_iso.name(),
                false,
                (request.target_repo.as_deref(), request.base_ref.as_deref()),
                runtime.as_ref(),
            )
            .map_err(MatterError::RuntimeRejected)?;
        let (repo, reference, base) = match admitted_repo {
            Some(repo) => {
                let reference = crate::git_baselines::resolve_dispatch_base(
                    &self.home,
                    turn.scope,
                    Some(&repo),
                    request.base_ref.as_deref(),
                );
                let base =
                    crate::worktree::baseline(&turn.workspace.join(&repo), reference.as_deref())
                        .map_err(MatterError::Rejected)?;
                (Some(repo), reference, Some(base))
            }
            None => {
                if parsed_iso == Isolation::Worktree {
                    return Err(MatterError::Rejected("needs-target"));
                }
                (None, None, None)
            }
        };
        let managed = repo.is_some();
        let delivery = upgraded_delivery(parent.delivery(), args.get("deliveryContract"), managed)?;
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
            delivery,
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
        let mut root = ExecutionContract::root_orthogonal(
            if managed {
                contract::TaskKind::Code
            } else {
                contract::TaskKind::General
            },
            contract::AccessMode::WorkspaceWrite,
            if managed {
                contract::WorkspaceBinding::GitWorktree
            } else {
                contract::WorkspaceBinding::InPlace
            },
            delivery,
            &digest,
        )?;
        root.validate_delivery(managed)?;
        root.grant_origin = format!("upgrade:{digest}");
        root.target_repo = repo;
        root.base_ref = base;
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
        if closed.is_object() {
            closed["closed"] = json!(true);
            MatterFiles::new(&self.home)
                .write_run_meta(id, previous, &closed.to_string())
                .map_err(file_error)?;
        } else if pending["request"]["legacyResume"] != true {
            return Err(MatterError::Rejected("contract_missing"));
        }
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
        let explicit_worker_title = args
            .get("workerTitle")
            .or_else(|| args.get("worker_title"))
            .or_else(|| args.get("title"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(wt) = explicit_worker_title {
            validate_text(wt, 120)?;
        }
        let runtime_spec = match args.get("targetRuntime").filter(|value| !value.is_null()) {
            Some(value) => Some(
                serde_json::from_value::<peer_protocol::runtime_harness::WorkerRuntimeSpec>(
                    value.clone(),
                )
                .map_err(|_| invalid())?,
            ),
            None => None,
        };
        let delegated = args.get("upgradeToWrite").is_some();
        let upgrade = owner || delegated;
        let mut fingerprint = if delegated {
            json!([
                "handoff-write",
                id,
                brief,
                args["targetRuntime"],
                args["upgradeToWrite"]
            ])
        } else if owner {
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
        if let Some(value) = args.get("deliveryContract") {
            fingerprint
                .as_array_mut()
                .ok_or_else(invalid)?
                .push(value.clone());
        }
        if let Some(wt) = explicit_worker_title {
            fingerprint
                .as_array_mut()
                .ok_or_else(invalid)?
                .push(json!({"workerTitle": wt}));
        }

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
        let (previous_id, previous_run, live_runs) = self.read(turn.scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            let live_runs = read.runs(id, 0, 100, true)?;
            let previous_from_doc = doc["pendingHandoff"]["request"]["previous"]
                .as_str()
                .or_else(|| doc["activeRunId"].as_str())
                .map(str::to_owned);
            let all_runs = read.runs(id, 0, 100, false)?;
            let (previous_id, previous_run) = match previous_from_doc {
                Some(active) => {
                    let matched = all_runs.into_iter().find(|run| {
                        run["sessionId"].as_str() == Some(active.as_str())
                            || run["runId"].as_str() == Some(active.as_str())
                    });
                    (Some(active), matched)
                }
                None => {
                    let latest = all_runs.into_iter().next();
                    let sid = latest
                        .as_ref()
                        .and_then(|run| run["sessionId"].as_str().map(str::to_owned));
                    (sid, latest)
                }
            };
            Ok((previous_id, previous_run, live_runs))
        })?;
        let Some(previous_id) = previous_id else {
            return Err(MatterError::Rejected("contract_missing"));
        };
        let lookup_session_id = previous_run
            .as_ref()
            .and_then(|run| run["sessionId"].as_str())
            .unwrap_or(&previous_id);
        let store = &self.store;
        let mut plan = None;
        for session in std::iter::once(previous_id.as_str())
            .chain((lookup_session_id != previous_id).then_some(lookup_session_id))
        {
            for key in store.worker_session_plans(turn.scope, session)? {
                let candidate = supervisor
                    .read_plan(&key)
                    .map_err(MatterError::RuntimeRejected)?;
                let origin = &candidate["delegationOrigin"];
                if origin["workspaceId"] == turn.scope
                    && origin["matterId"] == id
                    && origin["sessionId"] == session
                {
                    plan = Some(candidate);
                    break;
                }
            }
            if plan.is_some() {
                break;
            }
        }
        let meta = self.meta(id, &previous_id);
        let previous_unknown = self.read(turn.scope, |read| {
            let Some(read) = read else {
                return Ok(false);
            };
            Ok(Self::live_runs_for_session(read, id, &previous_id)?
                .iter()
                .any(|run| run["state"] == "unknown"))
        })?;
        let any_unknown = live_runs
            .iter()
            .any(|run| run["state"] == "unknown" || run["hostStatus"] == "awaiting_outcome");
        let plan_unknown = plan.as_ref().is_some_and(|plan| {
            plan["delegationOrigin"]["runtimeOutcome"] == "unknown"
                || plan["status"] == "awaiting_outcome"
                || plan["runner"]["status"] == "awaiting_outcome"
                || plan["delegationOrigin"]["phase"] == "awaiting_outcome"
        });
        if meta["unknownOutcome"] == true || previous_unknown || plan_unknown {
            return Err(MatterError::Rejected("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"));
        }
        let raw_contract = self.store.read(turn.scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?
                .execution_contract(&previous_id)
        })?;
        let legacy_contract_missing = match &raw_contract {
            None => true,
            Some(Value::Object(map)) if map.is_empty() => true,
            Some(_) => false,
        };
        if (plan.is_none() || legacy_contract_missing) && any_unknown {
            return Err(MatterError::Rejected("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"));
        }
        let settled_without_live = previous_run
            .as_ref()
            .is_some_and(|run| run["state"] == "settled" && run["endedAt"].is_string())
            && live_runs.is_empty()
            && (doc["activeRunId"].is_null()
                || previous_run.as_ref().is_some_and(|run| {
                    doc["activeRunId"] == run["runId"] || doc["activeRunId"] == run["sessionId"]
                }));
        let plan_settled_ok = plan.as_ref().is_none_or(|p| {
            matches!(
                crate::supervisor::derive_session_status(p).as_str(),
                "completed"
                    | "result_ready"
                    | "cancelled"
                    | "failed"
                    | "interrupted"
                    | "superseded"
            )
        });
        if plan.is_none() && !settled_without_live {
            return Err(MatterError::Rejected(if !live_runs.is_empty() {
                "HANDOFF_BLOCKED_ACTIVE_RUN"
            } else {
                "contract_missing"
            }));
        }
        require_active(&doc)?;
        let mut pack = json!({
            "spec": self.artifact(turn.scope, id, "spec"),
            "report": self.artifact(turn.scope, id, "report"),
            "diff": self.artifact(turn.scope, id, "diff"),
        });
        if pack["spec"].is_null() && legacy_contract_missing && settled_without_live {
            let written_spec =
                crate::matter::spec_files::publish_spec(&self.home, turn.scope, &doc, brief)?;
            self.register(
                turn.scope,
                id,
                "spec",
                "matter",
                doc["briefRevision"].as_i64().unwrap_or(1),
                &written_spec,
            )?;
            pack["spec"] = pointer("spec", &written_spec);
        }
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
        let (mut parent, legacy_resume, legacy_reference) = if !legacy_contract_missing {
            let mut parent: ExecutionContract = serde_json::from_value(
                raw_contract.ok_or(MatterError::Rejected("contract_missing"))?,
            )
            .map_err(|_| invalid())?;
            parent.delivery_contract = Some(parent.delivery());
            (parent, false, None)
        } else {
            if !settled_without_live || !plan_settled_ok {
                return Err(MatterError::Rejected("contract_missing"));
            }
            let prev_run = previous_run
                .as_ref()
                .ok_or(MatterError::Rejected("contract_missing"))?;
            let legacy_read_only = prev_run["executionMode"].as_str() != Some("write");
            let legacy_delivery: DeliveryContract = prev_run["deliveryContract"]
                .as_str()
                .and_then(|s| serde_json::from_value(json!(s)).ok())
                .unwrap_or(if legacy_read_only {
                    DeliveryContract::ResearchReport
                } else {
                    DeliveryContract::CodePatch
                });
            let force_read_only = args
                .get("narrow")
                .and_then(|n| n["force_read_only"].as_bool())
                .unwrap_or(false);
            if legacy_read_only {
                let mut parent =
                    ExecutionContract::root(true, "none", &format!("legacy-resume:{operation}"))?;
                parent.legacy_compat = true;
                parent.delivery_contract = Some(DeliveryContract::ResearchReport);
                (parent, true, None)
            } else if force_read_only {
                let mut parent =
                    ExecutionContract::root(false, "none", &format!("legacy-resume:{operation}"))?;
                parent.legacy_compat = true;
                parent.delivery_contract = Some(DeliveryContract::ConditionalFix);
                (parent, true, None)
            } else {
                let policy = crate::verifier::delegated_access(&self.home, turn.scope)
                    .map_err(MatterError::RuntimeRejected)?
                    .snapshot()
                    .map_err(|_| MatterError::Rejected("permission_unavailable"))?;
                if policy.0 == peer_protocol::LocalAccessLevel::RestrictedLocal {
                    return Err(MatterError::Rejected("write_not_authorized"));
                }
                let hint_repo = prev_run["deliveryBinding"]["repoKey"]
                    .as_str()
                    .or_else(|| {
                        plan.as_ref()
                            .and_then(|p| p["deliveryBinding"]["repoKey"].as_str())
                    })
                    .filter(|v| !v.is_empty());
                let hint_base = prev_run["deliveryBinding"]["baseRef"]
                    .as_str()
                    .or_else(|| {
                        plan.as_ref()
                            .and_then(|p| p["deliveryBinding"]["baseRef"].as_str())
                    })
                    .filter(|v| !v.is_empty());
                let resume_iso = if hint_repo.is_some() {
                    "worktree"
                } else {
                    "auto"
                };
                let admitted_repo = match supervisor.admit_matter_dispatch(
                    (turn.scope, turn.workspace),
                    resume_iso,
                    false,
                    (hint_repo, hint_base),
                    runtime_spec.as_ref(),
                ) {
                    Ok(repo) => repo,
                    Err(err)
                        if matches!(
                            err.code,
                            "WORKTREE_REQUIRES_GIT_REPO"
                                | "WORKTREE_REPO_NOT_FOUND"
                                | "INVALID_TARGET_REPO"
                        ) =>
                    {
                        supervisor
                            .admit_matter_dispatch(
                                (turn.scope, turn.workspace),
                                "none",
                                false,
                                (None, None),
                                runtime_spec.as_ref(),
                            )
                            .map_err(MatterError::RuntimeRejected)?
                    }
                    Err(err) => return Err(MatterError::RuntimeRejected(err)),
                };
                match admitted_repo {
                    Some(repo) => {
                        let reference = crate::git_baselines::resolve_dispatch_base(
                            &self.home,
                            turn.scope,
                            Some(&repo),
                            hint_base,
                        );
                        let base = crate::worktree::baseline(
                            &turn.workspace.join(&repo),
                            reference.as_deref(),
                        )
                        .map_err(MatterError::Rejected)?;
                        let mut parent = ExecutionContract::root(
                            false,
                            "worktree",
                            &format!("legacy-resume:{operation}"),
                        )?;
                        parent.legacy_compat = true;
                        parent.delivery_contract =
                            Some(if legacy_delivery == DeliveryContract::ResearchReport {
                                DeliveryContract::ConditionalFix
                            } else {
                                legacy_delivery
                            });
                        parent.target_repo = Some(repo);
                        parent.base_ref = Some(base);
                        (parent, true, reference)
                    }
                    None => {
                        let mut parent = ExecutionContract::root_orthogonal(
                            contract::TaskKind::General,
                            contract::AccessMode::WorkspaceWrite,
                            contract::WorkspaceBinding::InPlace,
                            DeliveryContract::ConditionalFix,
                            &format!("legacy-resume:{operation}"),
                        )?;
                        parent.legacy_compat = true;
                        (parent, true, None)
                    }
                }
            }
        };
        parent.delivery_contract = Some(parent.delivery());
        if !upgrade
            && args.get("deliveryContract").is_some_and(|v| {
                *v != json!(parent.delivery())
                    && !(legacy_resume
                        && parent.delivery() == DeliveryContract::ConditionalFix
                        && *v == json!(DeliveryContract::CodePatch))
            })
        {
            return Err(MatterError::Rejected("delivery_contract_frozen"));
        }
        let (contract, reference) = if upgrade {
            let (candidate, digest, reference) =
                self.upgrade_contract(supervisor, turn, args, &previous_id, &parent)?;
            if owner && args["approvalDigest"].is_null() {
                return Ok(
                    json!({"ok":true,"requiresApproval":true,"matterId":id,"previousRunId":previous_id,
                    "from":parent,"to":candidate.get(),"approvalDigest":digest}),
                );
            }
            if owner && args["approvalDigest"] != digest {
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
            let inherited_reference = if parent.isolation == Isolation::Worktree {
                legacy_reference.or_else(|| {
                    plan.as_ref()
                        .and_then(|p| p["deliveryBinding"]["baseRef"].as_str())
                        .or_else(|| {
                            previous_run
                                .as_ref()
                                .and_then(|r| r["deliveryBinding"]["baseRef"].as_str())
                        })
                        .filter(|v| !v.is_empty())
                        .map(str::to_owned)
                })
            } else {
                None
            };
            (
                build_contract(Some(&parent), request, turn.holds_lease)?,
                inherited_reference,
            )
        };
        if !owner
            && !doc["pendingHandoff"].is_object()
            && let Some(receipt) =
                self.retry_breaker(turn.scope, id, operation, &fingerprint, None)?
        {
            return Ok(receipt);
        }
        let c = contract.get();
        let reference = reference
            .as_deref()
            .filter(|_| c.isolation == Isolation::Worktree);
        // Never silently redirect a narrowed, explicitly bound nested repository.
        if !upgrade
            && c.read_only
            && c.target_repo.is_none()
            && let Some(repo) = parent.target_repo.as_deref()
        {
            supervisor
                .admit_matter_dispatch(
                    (turn.scope, turn.workspace),
                    "none",
                    true,
                    (Some(repo), None),
                    None,
                )
                .map_err(MatterError::RuntimeRejected)?;
            if turn.workspace.join(repo).canonicalize().ok() != turn.workspace.canonicalize().ok() {
                return Err(MatterError::Rejected("INVALID_TARGET_REPO"));
            }
        }
        c.validate_delivery(
            c.isolation == Isolation::Worktree && c.base_ref.is_some() && c.target_repo.is_some(),
        )?;
        let mut payload = Value::Object(Default::default());
        for field in [
            "matterId",
            "operationId",
            "brief",
            "targetRuntime",
            "narrow",
            "upgrade_request",
            "approvalDigest",
            "deliveryContract",
            "upgradeToWrite",
        ] {
            if let Some(value) = args.get(field) {
                payload[field] = value.clone();
            }
        }
        let lease = self.store.read(turn.scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?
                .handoff_lease_fence(id, &previous_id)
        })?;
        let previous_epoch = plan
            .as_ref()
            .and_then(|p| p["delegationOrigin"]["followUpEpoch"].as_u64())
            .or_else(|| {
                previous_run
                    .as_ref()
                    .and_then(|r| r["followUpEpoch"].as_u64())
            })
            .unwrap_or_default();
        let epoch_value = plan
            .as_ref()
            .map(|p| p["delegationOrigin"]["followUpEpoch"].clone())
            .unwrap_or_else(|| json!(previous_epoch));
        let mut request = json!({"args":payload,"lease":lease,"activeRunId":doc["activeRunId"],"previous":previous_id,"anchors":turn.anchors,"conversation":turn.conversation_id,
            "ownerApproved":owner,"briefRevision":doc["briefRevision"],"epoch":epoch_value,
            "contractDigest":crate::sha256_json(&json!(c))});
        if legacy_resume {
            request["legacyResume"] = json!(true);
        }
        let pending = &doc["pendingHandoff"];
        if pending.is_object() && pending["request"] != request {
            return Err(MatterError::Rejected("handoff_conflict"));
        }
        let current = pending["phase"].as_str().unwrap_or("");
        let preflight = || -> Result<()> {
            if upgrade
                && format!(
                    "upgrade:{}",
                    self.upgrade_contract(supervisor, turn, args, &previous_id, &parent)?
                        .1
                ) != c.grant_origin
            {
                return Err(MatterError::Rejected("upgrade_approval_stale"));
            }
            let admit_base = if upgrade { reference } else { None };
            supervisor
                .admit_matter_dispatch(
                    (turn.scope, turn.workspace),
                    c.isolation.name(),
                    c.read_only,
                    (c.target_repo.as_deref(), admit_base),
                    runtime_spec.as_ref(),
                )
                .map_err(MatterError::RuntimeRejected)?;
            if let (Some(repo), Some(base)) = (&c.target_repo, &c.base_ref) {
                let repo_path = turn.workspace.join(repo);
                if upgrade {
                    if crate::worktree::baseline(&repo_path, reference)
                        .ok()
                        .as_ref()
                        != Some(base)
                    {
                        return Err(MatterError::Rejected("base_changed"));
                    }
                } else if c.isolation == Isolation::Worktree
                    && crate::worktree::resolve_commit(&repo_path, base).as_ref() != Some(base)
                {
                    return Err(MatterError::Rejected("base_changed"));
                }
            }
            if !upgrade
                && c.isolation == Isolation::Worktree
                && let Some(p) = plan.as_ref()
                && matches!(
                    crate::supervisor::derive_session_status(p).as_str(),
                    "cancelled" | "failed" | "superseded" | "result_ready"
                )
                && p["deliveryBinding"]["executionIsolation"] == "worktree"
                && let Some(rev) =
                    crate::worktree::candidate_worktree_revision(&p["deliveryBinding"])
                && rev["clean"] != true
            {
                return Err(MatterError::Rejected("HANDOFF_BLOCKED_WORKTREE_UNSETTLED"));
            }
            Ok(())
        };
        let advance = |expected: &str, phase: &str| -> Result<()> {
            self.store.write(turn.scope, |tx| {
                let mut latest = tx.get(id)?;
                let aborting = matches!(phase, "abort" | "abort_stopping_old");
                if !aborting {
                    require_active(&latest)?;
                }
                if !aborting
                    && (tx.handoff_lease_fence(id, &previous_id)? != lease
                        || latest["activeRunId"] != doc["activeRunId"]
                        || latest["briefRevision"] != doc["briefRevision"]
                        || ((legacy_resume || plan.is_none())
                            && !tx.runs(id, 0, 100, true)?.is_empty())
                        || Self::live_runs_for_session(tx, id, &previous_id)?
                            .iter()
                            .any(|r| {
                                r["state"] == "unknown"
                                    || r["followUpEpoch"].as_u64().unwrap_or_default()
                                        > previous_epoch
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
                if aborting {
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
        let rollback_stopping_old = |err: &MatterError| {
            let unknown_or_restart = match err {
                MatterError::Rejected(code) => matches!(
                    *code,
                    "simulated_restart" | "HANDOFF_BLOCKED_UNKNOWN_OUTCOME" | "OUTCOME_UNKNOWN"
                ),
                MatterError::RuntimeRejected(e) => matches!(
                    e.code,
                    "HANDOFF_BLOCKED_UNKNOWN_OUTCOME"
                        | "OUTCOME_UNKNOWN"
                        | "DISPATCH_OUTCOME_UNKNOWN"
                ),
                _ => false,
            };
            if unknown_or_restart {
                return;
            }
            let has_unknown_run = self
                .read(turn.scope, |read| {
                    Ok(read
                        .ok_or(MatterStoreError::NotFound)?
                        .runs(id, 0, 100, true)?
                        .into_iter()
                        .any(|r| r["state"] == "unknown" || r["hostStatus"] == "awaiting_outcome"))
                })
                .unwrap_or(true);
            let successor_spawned = store
                .successor_plan(turn.scope, id, operation, &previous_id)
                .map_or(true, |key| key.is_some());
            if !has_unknown_run && !successor_spawned {
                let _ = advance("stopping_old", "abort_stopping_old");
            }
        };
        let mut handoff_commit: Option<String> = None;
        if let Some(plan) = plan.as_ref() {
            let status = crate::supervisor::derive_session_status(plan);
            let completed = status == "result_ready"
                && self.read(turn.scope, |read| {
                    let origin = &plan["delegationOrigin"];
                    let row = read.ok_or(MatterStoreError::NotFound)?.run(
                        id,
                        origin["sessionId"].as_str().ok_or_else(invalid)?,
                        origin["followUpEpoch"].as_u64().ok_or_else(invalid)?,
                    )?;
                    Ok(row["state"] == "settled"
                        && row["resultId"].is_string()
                        && row["runId"] == plan["checkpointRun"]
                        && row["executionOutcome"] == "completed")
                })?;
            if !completed && !matches!(status.as_str(), "cancelled" | "failed" | "superseded") {
                let stopped = match supervisor
                    .cancel_session_by_agent(turn.scope, &previous_id, "matter handoff", true)
                    .map_err(MatterError::RuntimeRejected)
                {
                    Ok(stopped) => stopped,
                    Err(err) => {
                        rollback_stopping_old(&err);
                        return Err(err);
                    }
                };
                if !matches!(
                    stopped.status.as_str(),
                    "cancelled" | "failed" | "interrupted" | "superseded"
                ) {
                    let err = MatterError::Rejected("HANDOFF_BLOCKED_ACTIVE_RUN");
                    rollback_stopping_old(&err);
                    return Err(err);
                }
            }
            let stopped_plan = match supervisor
                .find_plan_by_session(turn.scope, &previous_id)
                .or_else(|| {
                    (lookup_session_id != previous_id)
                        .then(|| supervisor.find_plan_by_session(turn.scope, lookup_session_id))
                        .flatten()
                })
                .ok_or(MatterStoreError::NotFound.into())
            {
                Ok(p) => p,
                Err(err) => {
                    rollback_stopping_old(&err);
                    return Err(err);
                }
            };
            if let Err(err) = supervisor
                .guard_handoff_plan(&stopped_plan)
                .map_err(MatterError::RuntimeRejected)
            {
                rollback_stopping_old(&err);
                return Err(err);
            }
            if !upgrade
                && c.isolation == Isolation::Worktree
                && let (Some(repo), Some(frozen_base)) = (&c.target_repo, &c.base_ref)
            {
                let old_binding = &stopped_plan["deliveryBinding"];
                let repo_path = turn.workspace.join(repo);
                if old_binding["executionIsolation"] == "worktree" {
                    if let Some(rev) = crate::worktree::candidate_worktree_revision(old_binding) {
                        if rev["clean"] != true {
                            let err = MatterError::Rejected("HANDOFF_BLOCKED_WORKTREE_UNSETTLED");
                            rollback_stopping_old(&err);
                            return Err(err);
                        }
                        if let Some(tip) = rev["commit"].as_str()
                            && crate::worktree::is_ancestor(&repo_path, frozen_base, tip)
                        {
                            handoff_commit = Some(tip.to_owned());
                        }
                    } else if let Some(branch) = old_binding["branch"].as_str()
                        && let Some(tip) = crate::worktree::resolve_commit(
                            &repo_path,
                            &format!("refs/heads/{branch}"),
                        )
                        && crate::worktree::is_ancestor(&repo_path, frozen_base, &tip)
                    {
                        handoff_commit = Some(tip);
                    }
                }
                if handoff_commit.is_none() {
                    handoff_commit = Some(frozen_base.clone());
                }
            }
        } else {
            let current_live = self.read(turn.scope, |read| {
                Ok(read
                    .ok_or(MatterStoreError::NotFound)?
                    .runs(id, 0, 100, true)?)
            })?;
            if current_live
                .iter()
                .any(|run| run["state"] == "unknown" || run["hostStatus"] == "awaiting_outcome")
            {
                return Err(MatterError::Rejected("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"));
            }
            if !current_live.is_empty() {
                let err = MatterError::Rejected("HANDOFF_BLOCKED_ACTIVE_RUN");
                rollback_stopping_old(&err);
                return Err(err);
            }
            if !upgrade
                && c.isolation == Isolation::Worktree
                && let Some(frozen_base) = &c.base_ref
            {
                handoff_commit = Some(frozen_base.clone());
            }
        }
        checkpoint("stopped")?;
        let existing = store
            .successor_plan(turn.scope, id, operation, &previous_id)?
            .map(|key| supervisor.read_plan(&key))
            .transpose()
            .map_err(MatterError::RuntimeRejected)?
            .map(|p| supervisor.summarize(&p));
        let summary = if let Some(existing) = existing {
            existing
        } else {
            let worker_title =
                peer_state_kernel::derive_worker_title(&peer_state_kernel::WorkerTitleInput {
                    explicit_worker_title,
                    matter_title: doc["title"].as_str(),
                    brief: Some(brief),
                    sibling_run_count: 2,
                    engine_label: runtime_spec.as_ref().map(|s| s.instance_id.as_str()),
                    ..Default::default()
                });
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
                        title: worker_title.chars().take(60).collect(),
                        brief: if upgrade {
                            format!("Authorized write upgrade. Current deliveryContract={} supersedes the original spec delivery type.\n{assignment}",json!(c.delivery()))
                        } else { assignment },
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
                        roster:None,requested_contract: Some(c.clone()),
                        matter_id: id.to_owned(),
                        operation_id: operation.to_owned(),
                        brief_revision: doc["briefRevision"].as_u64().unwrap_or(1),
                        execution_mode: c.mode(),
                        review_commit: None,
                        context_handoff: None,
                        handoff_commit,
                        worker_title: Some(worker_title),
                    },
                    plan.as_ref().is_some_and(|p| {
                        p["delegationOrigin"]["requireIndependentVerifier"] == true
                    }) || args["requireIndependentVerifier"] == true,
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
        if upgrade
            && (next["deliveryBinding"]["baselineCommit"] != json!(c.base_ref)
                || next["deliveryBinding"]["repoKey"] != json!(c.target_repo))
        {
            return Err(MatterError::Rejected("upgrade_approval_stale"));
        }
        self.record_supervised_run(SupervisedRun {
            activation: Some(Activation {
                fingerprint: &fingerprint,
                pack: &pack,
                new_root: upgrade || legacy_resume,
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

impl MatterService {
    // Snapshot the evidence *before* each attempt. Re-reading the same Run
    // after another follow-up would otherwise rewrite its entire history.
    pub(super) fn retry_baseline(
        &self,
        read: &MatterRead<'_>,
        id: &str,
        run: Option<&str>,
    ) -> Result<Value> {
        let mut baseline = json!({"activitySeq":read.last_activity_seq(id)?});
        let Some(run) = run else { return Ok(baseline) };
        let fact = read.run_by_identity(id, run, None)?;
        let artifacts = read.latest_matter_artifacts(id)?;
        if let Some(r) = fact.as_ref()
            && (r["executionMode"] != "write"
                || r["deliveryContract"] == "research_report"
                || r["isolation"] == "none")
        {
            let mut proofs = Vec::new();
            for a in artifacts
                .iter()
                .filter(|a| a.run_id == run && a.kind == "report" && a.bytes > 0)
            {
                if let Ok(slice) = MatterFiles::new(&self.home).read_artifact_slice(
                    id,
                    &a.relative_path,
                    0,
                    peer_store::MAX_MATTER_ARTIFACT_BYTES,
                ) && crate::sha256_hex(&slice.bytes) == a.sha256
                    && !slice.bytes.trim_ascii().is_empty()
                {
                    proofs.push(a.sha256.clone());
                }
            }
            proofs.sort_unstable();
            proofs.dedup();
            let verdict = [
                &r["verificationV2"]["verdict"],
                &r["verificationV2"]["status"],
                &r["legacyVerification"],
                &r["verificationStatus"],
            ]
            .into_iter()
            .filter_map(Value::as_str)
            .find(|v| !v.trim().is_empty());
            if !proofs.is_empty() || verdict.is_some() {
                baseline["evidence"] = json!(crate::sha256_json(&json!([proofs, verdict])));
            }
        }
        if let Some(diff) = artifacts
            .into_iter()
            .find(|a| a.kind == "diff" && a.run_id == run)
            && let Ok(slice) = MatterFiles::new(&self.home).read_artifact_slice(
                id,
                &diff.relative_path,
                0,
                peer_store::MAX_MATTER_ARTIFACT_BYTES,
            )
            && crate::sha256_hex(&slice.bytes) == diff.sha256
            && let Ok(data) = serde_json::from_slice::<Value>(&slice.bytes)
        {
            if data["diffStatus"] == "ready"
                && data["filesChanged"].as_u64().unwrap_or_default() > 0
            {
                baseline["code"] = json!(diff.sha256);
            }
            return Ok(baseline);
        }
        if let Some(fact) = fact {
            let git = &fact["git"];
            let files = git.get("changedFiles").unwrap_or(&fact["changedFiles"]);
            if let Some(head) = git["headSha"].as_str().filter(|h| !h.is_empty())
                && git["baseSha"] != head
                && !files.as_array().is_some_and(Vec::is_empty)
            {
                baseline["code"] = json!(head);
            } else if git["headSha"].is_null() && files.as_array().is_some_and(|f| !f.is_empty()) {
                baseline["code"] = json!(crate::sha256_json(files));
            }
        }
        Ok(baseline)
    }

    fn retry_counts(&self, read: &MatterRead<'_>, doc: &Value) -> Result<(usize, usize)> {
        let id = matter_id(doc)?;
        let mut after = self.retry_baseline(read, id, doc["activeRunId"].as_str())?;
        let mut total = 0;
        let mut idle = 0;
        let mut end = read.latest_matter_event_seq(id)?;
        while end > 0 {
            let start = (end - 64).max(0);
            for row in read
                .list_matter_events(id, start, (end - start) as u32)?
                .into_iter()
                .rev()
            {
                if row.author_role == "owner"
                    && serde_json::from_str::<Value>(&row.payload_json).map_err(|_| invalid())?["staleRunReply"]
                        != true
                {
                    return Ok((total, idle));
                }
                if row.kind != "handoff_run"
                    && !(row.kind == "revision_request" && row.author_role == "parent_bot")
                {
                    continue;
                }
                let payload: Value =
                    serde_json::from_str(&row.payload_json).map_err(|_| invalid())?;
                if payload["staleRunReply"] == true {
                    continue;
                }
                let before = &payload["retryBaseline"];
                // Legacy owner upgrades were recorded as host handoffs.
                if row.kind == "handoff_run"
                    && before.is_null()
                    && payload["parentContractDigest"].is_null()
                    && payload["executionContract"]["grant_origin"]
                        .as_str()
                        .is_some_and(|v| v.starts_with("upgrade:"))
                {
                    return Ok((total, idle));
                }
                // UI reruns can exist only in the activity log.
                if let Some(mut seq) = before["activitySeq"].as_u64() {
                    while seq < after["activitySeq"].as_u64().unwrap_or_default() {
                        let page = read.activities(id, seq, 100)?;
                        let Some(last) = page.last() else { break };
                        if page.iter().any(|a| a.actor_kind == "user") {
                            return Ok((total, idle));
                        }
                        seq = last.seq;
                    }
                }
                if total == idle
                    && ["code", "evidence"]
                        .iter()
                        .all(|key| after[*key].is_null() || after[*key] == before[*key])
                {
                    idle += 1;
                }
                total += 1;
                after = before.clone();
            }
            end = start;
        }
        Ok((total, idle))
    }

    // Both admission paths hold the same per-Matter successor lock. Recheck
    // under SQLite's write transaction before publishing a decision + receipt.
    pub(super) fn retry_breaker(
        &self,
        scope: &str,
        id: &str,
        operation: &str,
        fingerprint: &Value,
        expected: Option<u64>,
    ) -> Result<Option<Value>> {
        let limit = |(total, idle): (usize, usize)| total >= 6 || idle >= 3;
        let trip = self.read(scope, |r| {
            let read = r.ok_or(MatterStoreError::NotFound)?;
            let doc = read.get(id)?;
            if doc["pendingHandoff"].is_object() {
                return Err(MatterError::Rejected("handoff_pending"));
            }
            Ok(limit(self.retry_counts(read, &doc)?))
        })?;
        if !trip {
            return Ok(None);
        }
        let mut mirror = None;
        let commit = self.store.mutate(scope, operation, fingerprint, |tx| -> Result<Value> {
            let mut doc = tx.get(id)?;
            require_active(&doc)?;
            let versions = current_versions(&doc);
            if expected.is_some_and(|v| v != versions.revision) {
                return Err(MatterStoreError::RevisionConflict {
                    revision: versions.revision,
                    brief_revision: doc["briefRevision"].as_u64().unwrap_or_default(),
                }.into());
            }
            let (total, idle) = self.retry_counts(tx, &doc)?;
            if !limit((total, idle)) {
                return Err(MatterError::Rejected("handoff_changed"));
            }
            let mut receipt = json!({
                "ok":true,"deduped":false,"matterId":id,
                "circuitBreakerTripped":true,"autoEscalatedToOwner":true,
                "reason":"autonomous_retry_limit_reached","autonomousStreak":total,"noProgressStreak":idle,
                "lifecycleState":"waiting_input","waitingOn":"owner",
                "message":"已触发父子自动重试熔断并自动转交主人确认。请停止继续打回或交接，直接向主人简要说明当前阻塞原因并等待回复。"
            });
            if !unresolved_decision(&doc) {
                let op = Operation { scope, id: operation, actor: Actor::MainBot(id), memory_refs: &[] };
                mirror = Some(escalate_retries(tx, &mut doc, &op, total, idle)?);
                bump(&mut doc, true);
                tx.replace(id, versions, &doc)?;
            }
            receipt["eventId"] = doc["needsYouDecision"]["sourceEventId"].clone();
            receipt["seq"] = doc["latestSeq"].clone();
            receipt["revision"] = doc["revision"].clone();
            Ok(receipt)
        })?;
        if let Some(event) = mirror {
            self.mirror_event(id, &event);
        }
        Ok(Some(commit.receipt))
    }
}

fn escalate_retries(
    tx: &MatterWrite<'_>,
    doc: &mut Value,
    op: &Operation<'_>,
    total: usize,
    idle: usize,
) -> Result<MatterEventRow> {
    let id = matter_id(doc)?.to_owned();
    let reason = if idle >= 3 {
        format!("最近 {idle} 轮没有新的进展")
    } else {
        "已达到自主重试上限".into()
    };
    let question =
        format!("已连续自主重试 {total} 轮仍未完成，{reason}。已暂停自动重试，接下来如何处理？");
    let managed = match doc["activeRunId"].as_str() {
        Some(run) => tx
            .run_by_identity(&id, run, None)?
            .is_some_and(|r| r["executionMode"] == "write" && r["isolation"] == "worktree"),
        None => false,
    };
    let draft = DecisionDraft {
        context: "已暂停自动重试".into(),
        question: question.clone(),
        options: [
            ("continue", "放行继续新一轮排查或修复"),
            ("worktree", "在独立工作区重新执行"),
            ("pause", "暂停或取消该任务书"),
        ]
        .into_iter()
        .filter(|(key, _)| managed || *key != "worktree")
        .map(|(id, label)| DecisionOption {
            id: id.into(),
            label: label.into(),
            recommended: false,
            summary: None,
        })
        .collect(),
        approve_done_means: None,
    };
    let mut decision = prepare_decision(&draft, doc)?;
    let event = tx.append_matter_event(
        &id,
        CollaborationEvent {
            kind: "needs_you",
            role: "parent_bot",
            author: "parent_bot",
            run_id: doc["activeRunId"].as_str().map(str::to_owned),
            reply_to: None,
            blocking: true,
            body: &question,
            payload: json!({
                "blocking":true,"options":decision["options"],
                "autonomousStreak":total,"noProgressStreak":idle
            }),
            artifact_path: None,
            artifact_sha: None,
            event_id: &event_id(op.id, "post"),
        }
        .into(),
    )?;
    decision["sourceEventId"] = json!(event.event_id);
    decision["retryLimit"] = json!(true);
    doc["latestSeq"] = json!(event.seq);
    doc["needsYouDecision"] = decision.clone();
    doc["needsYou"] = json!(true);
    set_state(
        doc,
        Status::Waiting,
        Some(&Waiting {
            reason: question,
            source: WakeSource {
                kind: WakeKind::UserDecision,
                r#ref: required_text(&decision, "requestId")?.into(),
            },
        }),
    )?;
    op.record(tx, doc, "decision_asked", "", decision)?;
    Ok(event)
}

// A direct owner revision already carries the next instruction. Close only
// the breaker decision and avoid enqueueing a second delivery to the Bot.
pub(super) fn accept_owner_revision(
    tx: &MatterWrite<'_>,
    doc: &mut Value,
    scope: &str,
    operation: &str,
    body: &str,
) -> Result<()> {
    tx.reset_retry_budget(matter_id(doc)?)?;
    let answer = event_id(operation, "retry-answer");
    let id = matter_id(doc)?.to_owned();
    let decision = &mut doc["needsYouDecision"];
    decision["settledAt"] = json!(now());
    decision["answerReceiptId"] = json!(answer);
    decision["answerText"] = json!(body);
    let receipt = decision.clone();
    tx.append_matter_event(
        &id,
        CollaborationEvent {
            kind: "owner_reply",
            role: "owner",
            author: "owner",
            run_id: None,
            reply_to: Some(required_text(&receipt, "sourceEventId")?.into()),
            blocking: false,
            body,
            payload: json!({"requestId":receipt["requestId"]}),
            artifact_path: None,
            artifact_sha: None,
            event_id: &answer,
        }
        .into(),
    )?;
    doc["needsYou"] = json!(doc["otherHumanGate"] == true || doc["openGateId"].is_string());
    doc["lastDecisionReceipt"] = receipt.clone();
    Operation {
        scope,
        id: operation,
        actor: Actor::User,
        memory_refs: &[],
    }
    .record(tx, doc, "decision_answered", body, receipt)?;
    Ok(())
}
