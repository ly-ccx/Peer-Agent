use super::{spec_files, *};
use crate::SessionSupervisor;
use peer_protocol::projection::DeliveryContract;

/// Session-based delivery cannot prove which immutable result was reviewed.
pub(super) fn waived_delivery(
    tx: &MatterRead<'_>,
    doc: &Value,
    request: &DeliveryRequest,
) -> Result<Value> {
    if request.session_id.is_some()
        || request.follow_up_epoch.is_some()
        || request.review_id.is_some()
    {
        return Err(MatterError::Rejected("UPGRADE_REQUIRED"));
    }
    validate_text(&request.summary, MAX_TEXT)?;
    let DoneMeans::Items(items) = parse(doc["doneMeans"].clone())? else {
        return Err(MatterError::Rejected("DELIVERY_EVIDENCE_REQUIRED"));
    };
    if items.is_empty() {
        return Err(MatterError::Rejected("DELIVERY_EVIDENCE_REQUIRED"));
    }
    for item in &items {
        let receipt = item
            .waiver_receipt_ref
            .as_deref()
            .filter(|_| item.status == CriterionStatus::Waived)
            .ok_or(MatterError::Rejected("DELIVERY_EVIDENCE_REQUIRED"))?;
        let approval = tx
            .decision_receipt(matter_id(doc)?, receipt)?
            .ok_or(MatterError::Rejected("USER_RECEIPT_REQUIRED"))?;
        if approval["answerOptionId"] != "approve"
            || approval["targetBriefRevision"]
                .as_u64()
                .and_then(|v| v.checked_add(1))
                != doc["briefRevision"].as_u64()
            || !approval["approveDoneMeans"].as_array().is_some_and(|a| {
                a.iter().any(|c| {
                    c["id"] == item.id && c["text"] == item.text && c["status"] == "waived"
                })
            })
        {
            return Err(MatterError::Rejected("USER_RECEIPT_REQUIRED"));
        }
    }
    Ok(json!({
        "summary":request.summary,"deliveredAt":now(),"briefRevision":doc["briefRevision"],
        "targetVersion":doc["briefRevision"],"commit":null,"evidenceRefs":[],"artifacts":[],
        "waiverReceiptRefs":items.iter().filter_map(|item|item.waiver_receipt_ref.as_deref()).collect::<Vec<_>>(),
    }))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaimSession {
    pub session_id: String,
    pub matter_id: Option<String>,
    pub brief: Option<Brief>,
    pub revision: Option<u64>,
}

impl MatterService {
    pub(crate) fn historical_session(&self, scope: &str, session: &str) -> Result<bool> {
        self.store
            .query(
                scope,
                peer_store::matter::MatterQuery::historical_session(session),
            )
            .map(Option::unwrap_or_default)
            .map_err(Into::into)
    }

    pub fn claim_legacy_session(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        operation_id: &str,
        claim: ClaimSession,
    ) -> Result<MatterCommit> {
        validate_key(&claim.session_id)?;
        let op = Operation {
            scope,
            id: operation_id,
            actor: Actor::User,
            memory_refs: &[],
        };
        let _transition = supervisor.transition_lock_for_matter()?;
        // Resolve by exact identity. Classic also allows aliases for lookup, never for ownership.
        let plan = supervisor.find_plan_by_session(scope, &claim.session_id);
        let summary = supervisor.list_sessions(scope);
        self.mutate(&op, &json!(["claim", claim]), |tx| {
            if let Some(owner)=tx.session_owner(&claim.session_id)? {
                if claim.matter_id.as_deref()==Some(&owner) && claim.brief.is_none()
                    && tx.is_historical_claim(&owner,&claim.session_id)? {
                    let doc=tx.get(&owner)?;
                    return Ok(json!({"ok":true,"version":VERSION,"workspaceId":scope,"matterId":owner,
                        "number":doc["number"],"revision":doc["revision"],"briefRevision":doc["briefRevision"],
                        "status":doc["status"],"alreadyClaimed":true}));
                }
                return Err(MatterStoreError::SessionOwned.into());
            }
            let plan = plan.as_ref().ok_or(MatterStoreError::NotFound)?;
            let origin=&plan["delegationOrigin"];
            let plan_id=plan["planId"].as_str().ok_or_else(invalid)?;
            let anchor=origin["anchorMessageId"].as_str().ok_or_else(invalid)?;
            validate_key(plan_id)?;
            validate_key(anchor)?;
            let epoch=origin["followUpEpoch"].as_u64().ok_or_else(invalid)?;
            let mut summaries=summary.iter().filter(|s|s.session_id==claim.session_id);
            if origin["workspaceId"]!=scope || origin["sessionId"]!=claim.session_id
                || !origin["matterId"].is_null() || !plan["matterId"].is_null()
                || !matches!((plan["status"].as_str(),origin["phase"].as_str()),
                    (Some("completed"),Some("completed")) | (Some("failed"),Some("failed")) |
                    (Some("cancelled"),Some("cancelled")) | (Some("superseded"),Some("superseded")))
                || !summaries.next().is_some_and(|s|s.plan_id==plan_id &&
                    matches!(s.status.as_str(),"accepted"|"result_ready"|"cancelled"|"failed"|"superseded"))
                || summaries.next().is_some() {
                return Err(MatterError::Rejected("SESSION_NOT_SETTLED"));
            }
            let (mut doc, existing) = match (&claim.matter_id, &claim.brief, claim.revision) {
                (Some(id), None, Some(revision)) => {
                    let versions = MatterVersions { revision, brief_revision: None };
                    (checked(tx, id, versions)?, Some(versions))
                }
                (None, Some(brief), None) => {
                    let (doc, _) = op.create(tx, brief, json!({
                        "kind":"legacy_session", "ref":claim.session_id,
                    }))?;
                    (doc, None)
                }
                _ => return Err(invalid()),
            };
            let id = matter_id(&doc)?.to_owned();
            tx.claim_historical_session(&id,&claim.session_id,epoch,plan_id,anchor,&crate::sha256_json(plan))?;
            let activity = op.record(tx, &doc, "session_claimed", "", json!({
                "sessionId":claim.session_id,"followUpEpoch":epoch,
                "planId":plan["planId"],"originalSource":origin["anchorMessageId"],
            }))?;
            if let Some(versions) = existing {
                bump(&mut doc, true);
                tx.replace(&id, versions, &doc)?;
            }
            Ok(receipt(&doc, &activity))
        })
    }
}

pub(super) fn candidate_git_version(plan: &Value) -> Result<Value> {
    let binding = &plan["deliveryBinding"];
    if binding["executionIsolation"] != "worktree" {
        return Ok(Value::Null);
    }
    let stale = || MatterError::Rejected("DELIVERY_EVIDENCE_STALE");
    let revision = crate::worktree::candidate_worktree_revision(binding).ok_or_else(stale)?;
    if plan
        .get("matterResultGit")
        .is_some_and(|stored| stored != &revision)
    {
        return Err(stale());
    }
    if plan["deliveryReview"]["snapshot"]["taskHead"]
        .as_str()
        .is_some_and(|head| revision["commit"] != head)
    {
        return Err(stale());
    }
    Ok(revision)
}

/// Only persisted binding facts are candidates. Missing or unverifiable fields
/// stay null. In particular the workspace HEAD is never a substitute for a base.
fn git_lineage(plan: &Value) -> Value {
    let binding = &plan["deliveryBinding"];
    if binding["executionIsolation"] == "worktree" && crate::worktree::verify_binding(binding) {
        return json!({
            "repo": binding["repoRoot"].as_str().map(str::to_owned).or_else(|| {
                binding["targetWorkspacePath"].as_str()
                    .and_then(|target| crate::worktree::repository_root(Path::new(target)))
            }),
            "baseBranch":binding["targetBranch"], "baseSha":binding["baselineCommit"],
            "taskBranch":binding["branch"],"isolation":"worktree",
        });
    }
    let main_repo = (binding["executionIsolation"] == "none")
        .then(|| {
            binding["targetWorkspacePath"]
                .as_str()
                .and_then(|target| crate::worktree::repository_root(Path::new(target)))
        })
        .flatten();
    json!({
        "repo":main_repo,"baseBranch":null,"baseSha":null,"taskBranch":null,
        "isolation":if main_repo.is_some() { Some("main_workspace") } else if binding["executionIsolation"] == "none" { Some("none") } else { None },
    })
}

#[derive(Clone)]
pub(crate) struct RunBinding {
    pub(crate) roster: Option<(String, u64)>,
    pub(crate) requested_contract: Option<super::contract::ExecutionContract>,
    pub(crate) matter_id: String,
    pub(crate) operation_id: String,
    pub(crate) brief_revision: u64,
    pub(crate) execution_mode: &'static str,
    pub(crate) review_commit: Option<String>,
    pub(crate) context_handoff: Option<peer_protocol::runtime_harness::ContextHandoffPack>,
    pub(crate) handoff_commit: Option<String>,
    pub(crate) worker_title: Option<String>,
}

impl RunBinding {
    pub(crate) fn apply(&self, origin: &mut Value) {
        if let Some((id, rev)) = &self.roster {
            origin["profileId"] = json!(id);
            origin["rosterRevision"] = json!(rev);
        }
        origin["matterId"] = json!(self.matter_id);
        origin["matterDispatchOperation"] = json!(self.operation_id);
        origin["matterBriefRevision"] = json!(self.brief_revision);
        origin["matterExecutionMode"] = json!(self.execution_mode);
        if let Some(title) = self
            .worker_title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            origin["workerTitle"] = json!(title);
        }
        if let Some(pack) = &self.context_handoff {
            origin["contextHandoffPack"] = json!(pack);
        }
    }

    pub(crate) fn from_previous(origin: &Value, git: &Value) -> Option<Self> {
        let mode: ExecutionMode = parse(origin["matterExecutionMode"].clone()).ok()?;
        Some(Self {
            roster: origin["profileId"]
                .as_str()
                .zip(origin["rosterRevision"].as_u64())
                .map(|(id, r)| (id.to_owned(), r)),
            requested_contract: serde_json::from_value(origin["requestedContract"].clone()).ok(),
            matter_id: origin["matterId"].as_str()?.to_owned(),
            operation_id: origin["matterDispatchOperation"].as_str()?.to_owned(),
            brief_revision: origin["matterBriefRevision"].as_u64()?,
            execution_mode: mode.as_str(),
            context_handoff: None,
            handoff_commit: None,
            worker_title: None,
            review_commit: (git["readOnlyReview"] == true)
                .then(|| git["baselineCommit"].as_str().map(str::to_owned))
                .flatten(),
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ExecutionMode {
    Write,
    ReadOnlyReview,
    ReadOnlyResearch,
}

impl ExecutionMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::ReadOnlyReview => "read_only_review",
            Self::ReadOnlyResearch => "read_only_research",
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Dispatch {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::contract::required_delivery"
    )]
    delivery_contract: Option<peer_protocol::projection::DeliveryContract>,
    execution_mode: ExecutionMode,
    instruction: String,
    #[serde(
        default,
        alias = "worker_title",
        skip_serializing_if = "Option::is_none"
    )]
    worker_title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    resource_tags: Vec<String>,
    #[serde(default)]
    required_capabilities: Vec<String>,
    session_id: Option<String>,
    expected_epoch: Option<u64>,
    review_commit: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    require_independent_verifier: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    isolation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    #[serde(skip)]
    frozen_profile: Option<(String, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime_spec: Option<peer_protocol::runtime_harness::WorkerRuntimeSpec>,
    #[serde(skip)]
    pub(super) handoff: Option<peer_store::delegation_handoff::DelegationHandoff>,
}

fn ensure_concurrency(runs: &[Value], request: &Dispatch) -> Result<()> {
    if request.execution_mode == ExecutionMode::ReadOnlyResearch {
        return Ok(());
    }
    let opposing = match request.execution_mode {
        ExecutionMode::Write => ExecutionMode::ReadOnlyReview,
        _ => ExecutionMode::Write,
    };
    for run in runs {
        if run["executionMode"] == request.execution_mode.as_str()
            || run["state"] == "unknown"
            || (run["executionMode"] == opposing.as_str()
                && (run["git"]["isolation"] != "worktree"
                    || run["liveIsolationLost"] == true
                    || (request.execution_mode == ExecutionMode::ReadOnlyReview
                        && request.review_commit.is_none())))
        {
            return Err(MatterError::Rejected("EXECUTION_CONFLICT"));
        }
    }
    Ok(())
}

impl MatterService {
    pub(crate) fn start_existing_worker(
        &self,
        supervisor: &SessionSupervisor,
        state: &mut crate::provider::TurnExecutionState,
        args: &Value,
        owner: bool,
    ) -> Result<Value> {
        if !state.holds_lease {
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        let scope = state.workspace_id.clone();
        let id = args["matterId"].as_str().ok_or_else(invalid)?;
        let revision = args["revision"].as_u64().ok_or_else(invalid)?;
        let operation = args["operationId"].as_str().ok_or_else(invalid)?;
        let spec = args["specRef"].as_str().ok_or_else(invalid)?;
        let doc = self
            .require_query(
                &scope,
                peer_store::matter::MatterQuery::get(id)
                    .and(peer_store::matter::MatterQuery::has_unreconciled_fence(id)),
            )
            .and_then(|(doc, fenced)| {
                if doc["revision"] != revision {
                    return Err(MatterError::Rejected("VERSION_CONFLICT"));
                }
                if fenced {
                    return Err(MatterError::Rejected("WORKTREE_FENCED"));
                }
                require_active(&doc)?;
                Ok(doc)
            })?;
        let versions = current_versions(&doc);
        let brief = doc["briefRevision"].as_u64().ok_or_else(invalid)?;
        let registered = spec_files::WorkerSpecification::load(&self.home, &scope, id, brief)
            .map_err(MatterError::RuntimeRejected)?;
        let artifact = registered.artifact;
        if spec != artifact.relative_path
            && spec != format!("spec/v{brief}.md")
            && spec != format!("sha256:{}", artifact.sha256)
        {
            return Err(invalid());
        }
        let bytes = peer_store::MatterFiles::new(&self.home)
            .read_artifact_slice(
                id,
                &format!("spec/v{brief}.md"),
                0,
                peer_store::MAX_MATTER_ARTIFACT_BYTES,
            )
            .map_err(|_| invalid())?;
        if crate::sha256_hex(&bytes.bytes) != artifact.sha256
            || bytes.total_bytes != bytes.bytes.len() as u64
        {
            return Err(MatterError::Rejected("VERSION_CONFLICT"));
        }
        let instruction = format!(
            "Follow the registered Matter specification (sha256:{}).",
            artifact.sha256
        );
        let delivery = args
            .get("deliveryContract")
            .cloned()
            .map(parse::<DeliveryContract>)
            .transpose()?;
        if args
            .get("accessMode")
            .is_some_and(|v| !matches!(v.as_str(), Some("workspace_write" | "read_only")))
            || args
                .get("workspaceBinding")
                .is_some_and(|v| !matches!(v.as_str(), Some("in_place" | "git_worktree" | "auto")))
        {
            return Err(invalid());
        }
        let requested_read_only = (args.get("accessMode").is_none()
            && delivery == Some(DeliveryContract::ResearchReport))
            || args
                .get("accessMode")
                .and_then(Value::as_str)
                .is_some_and(|m| m == "read_only")
            || args
                .get("workspaceMode")
                .and_then(Value::as_str)
                .is_some_and(|m| m == "read_only")
            || args
                .get("isolation")
                .and_then(Value::as_str)
                .is_some_and(|m| m == "read_only");
        if !requested_read_only && delivery == Some(DeliveryContract::ResearchReport) {
            return Err(MatterError::Rejected("research_report_requires_read_only"));
        }
        if requested_read_only && delivery == Some(DeliveryContract::CodePatch) {
            return Err(MatterError::Rejected(
                "delivery_requires_authorized_worktree",
            ));
        }
        let requested_isolation = args
            .get("workspaceBinding")
            .and_then(Value::as_str)
            .and_then(super::contract::Isolation::parse_compat)
            .or_else(|| {
                args.get("isolation")
                    .and_then(Value::as_str)
                    .and_then(super::contract::Isolation::parse_compat)
            })
            .or_else(|| {
                args.get("workspaceMode")
                    .and_then(Value::as_str)
                    .and_then(|m| match m {
                        "in_place" | "shared_workspace" | "read_only" => {
                            Some(super::contract::Isolation::None)
                        }
                        "git_worktree" => Some(super::contract::Isolation::Worktree),
                        _ => None,
                    })
            })
            .map(|iso| iso.name().to_owned())
            .unwrap_or_else(|| {
                if requested_read_only {
                    "none".to_owned()
                } else {
                    "auto".to_owned()
                }
            });
        let target_repo = args
            .get("targetRepo")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let base_ref = args
            .get("baseRef")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut runtime_spec = args.get("runtimeSpec").cloned().map(parse).transpose()?;
        let frozen_profile =
            crate::subagent_roster::select(&self.home, &scope, args, &mut runtime_spec)
                .map_err(MatterError::RuntimeRejected)?;
        let admitted_repo = supervisor
            .admit_matter_dispatch(
                (&scope, &state.workspace_path),
                &requested_isolation,
                requested_read_only,
                (target_repo.as_deref(), base_ref.as_deref()),
                runtime_spec.as_ref(),
            )
            .map_err(MatterError::RuntimeRejected)?;
        let effective_isolation = if admitted_repo.is_some() {
            "worktree".to_owned()
        } else {
            "none".to_owned()
        };
        let request = Dispatch {
            delivery_contract: delivery,
            execution_mode: if requested_read_only {
                ExecutionMode::ReadOnlyResearch
            } else {
                ExecutionMode::Write
            },
            instruction,
            worker_title: args
                .get("workerTitle")
                .or_else(|| args.get("worker_title"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(120).collect()),
            resource_tags: vec![],
            required_capabilities: vec![],
            session_id: None,
            expected_epoch: None,
            review_commit: None,
            require_independent_verifier: false,
            isolation: Some(effective_isolation),
            target_repo: admitted_repo.or(target_repo),
            base_ref,
            profile: frozen_profile.as_ref().map(|v| v.0.clone()),
            frozen_profile,
            runtime_spec,
            handoff: None,
        };
        let op = Operation {
            scope: &scope,
            id: operation,
            actor: if owner {
                Actor::User
            } else {
                Actor::MainBot(operation)
            },
            memory_refs: &[],
        };
        let commit = self.dispatch_bound_run(
            supervisor,
            state,
            &op,
            id,
            versions,
            request,
            Some(artifact.relative_path),
        )?;
        Ok(commit.receipt)
    }
    pub(super) fn dispatch_run(
        &self,
        supervisor: &SessionSupervisor,
        state: &mut crate::provider::TurnExecutionState,
        op: &Operation<'_>,
        id: &str,
        versions: MatterVersions,
        request: Dispatch,
    ) -> Result<MatterCommit> {
        self.dispatch_bound_run(supervisor, state, op, id, versions, request, None)
    }
    #[allow(clippy::too_many_arguments)]
    fn dispatch_bound_run(
        &self,
        supervisor: &SessionSupervisor,
        state: &mut crate::provider::TurnExecutionState,
        op: &Operation<'_>,
        id: &str,
        versions: MatterVersions,
        request: Dispatch,
        registered_spec: Option<String>,
    ) -> Result<MatterCommit> {
        let initial = |doc: &Value| {
            doc["status"] == "pending"
                && doc["cancelSettling"] != true
                && doc["deliveryHistory"].as_array().is_none_or(Vec::is_empty)
        };
        let first = state.logical.clone().filter(|t| t.task.is_some());
        let fingerprint = if let Some(t) = &first {
            let fp = json!([
                "matter_start_run",
                id,
                versions.revision,
                versions.brief_revision,
                request
            ]);
            let (existing, checks) = self.require_query(
                op.scope,
                peer_store::matter::MatterQuery::dispatch_check(
                    id,
                    op.id,
                    json!([op.actor.name(), fp]),
                    versions,
                ),
            )?;
            if let Some((doc, first)) = checks {
                if !initial(&doc)
                    || t.task.as_ref().is_none_or(|(target, brief)| {
                        target != id || Some(*brief) != versions.brief_revision
                    })
                {
                    return Err(MatterError::Rejected("MATTER_TARGET_FROZEN"));
                }
                first?;
            }
            if let Some(commit) = existing {
                if commit.receipt["run"].is_null() {
                    return Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"));
                }
                return Ok(commit);
            }
            fp
        } else {
            json!(["dispatch", id, versions.revision, request])
        };
        spec_files::validate_artifact_text(&request.instruction, "instruction")?;
        let coordination_parent = supervisor
            .matter_parent(op.scope, id, &state.conversation_id)
            .map_err(MatterError::RuntimeRejected)?;
        if request.session_id.is_some() != request.expected_epoch.is_some()
            || crate::bot_bus::validate_tags(&request.resource_tags).is_err()
            || request.required_capabilities.len() > 24
            || request
                .isolation
                .as_deref()
                .is_some_and(|isolation| !matches!(isolation, "auto" | "none" | "worktree"))
            || (request.base_ref.is_some() && request.execution_mode != ExecutionMode::Write)
            || (request.review_commit.is_some()
                && request.execution_mode != ExecutionMode::ReadOnlyReview)
        {
            return Err(invalid());
        }
        if let (Some(session), Some(delivery)) = (&request.session_id, request.delivery_contract) {
            let value = self
                .store
                .require(
                    op.scope,
                    peer_store::matter::MatterQuery::execution_contract(session),
                )?
                .ok_or(MatterError::Rejected("contract_missing"))?;
            let frozen: super::contract::ExecutionContract = parse(value)?;
            if delivery != frozen.delivery() {
                return Err(MatterError::Rejected("delivery_contract_frozen"));
            }
        }
        let mut request = request;
        let mut roster = request.frozen_profile.take();
        if let Some(id) = &request.profile
            && roster.is_none()
        {
            if request.session_id.is_some()
                || request.expected_epoch.is_some()
                || request.runtime_spec.is_some()
            {
                return Err(invalid());
            }
            let (spec, revision) = crate::subagent_roster::resolve(&self.home, op.scope, id)
                .map_err(MatterError::RuntimeRejected)?;
            request.runtime_spec = Some(spec);
            roster = Some((id.clone(), revision));
        } else if registered_spec.is_none()
            && roster.is_none()
            && request.session_id.is_none()
            && request.expected_epoch.is_none()
            && request.handoff.is_none()
            && !request.require_independent_verifier
            && request.execution_mode != ExecutionMode::ReadOnlyReview
        {
            roster = crate::subagent_roster::select_unnamed(
                &self.home,
                op.scope,
                &mut request.runtime_spec,
            )
            .map_err(MatterError::RuntimeRejected)?;
        }
        if request.session_id.is_some() && request.runtime_spec.is_some() {
            return Err(MatterError::Rejected("USE_RUNTIME_HANDOFF"));
        }
        if request.session_id.is_none() {
            supervisor
                .resolve_worker_selection(
                    op.scope,
                    request.runtime_spec.as_ref(),
                    request.execution_mode != ExecutionMode::Write,
                )
                .map_err(MatterError::RuntimeRejected)?;
        }
        let profile = crate::BotProfileStore::new(&self.home)
            .read(op.scope)
            .filter(crate::BotProfile::is_active)
            .ok_or(MatterError::Rejected("NOT_FOUND"))?;
        profile
            .agent_conversation_id
            .as_deref()
            .ok_or(MatterError::Rejected("NOT_FOUND"))?;
        let anchors = state.current_input_anchors.clone();
        if anchors.is_empty() {
            return Err(MatterError::Rejected("CURRENT_USER_REQUIRED"));
        }
        let current = self.require_query(op.scope, peer_store::matter::MatterQuery::get(id))?;
        // Preserve the admitted root in the reservation so foreground and
        // restart reconciliation freeze exactly the same successor ceiling.
        let contract = if request.session_id.is_none() {
            if !state.holds_lease {
                return Err(MatterError::Rejected("invalid_execution_contract"));
            }
            use super::contract::{
                AccessMode, ContractRequest, DeliveryContract, ExecutionContract, Isolation,
                TaskKind, WorkspaceBinding, build_contract,
            };
            let requested_iso = request
                .isolation
                .as_deref()
                .and_then(Isolation::parse_compat)
                .map(Isolation::name)
                .unwrap_or("auto");
            let read_only = request.execution_mode != ExecutionMode::Write;
            let mut expects_worktree = false;
            let mut blocked_multi_repo = false;
            if !read_only {
                match supervisor.admit_matter_dispatch(
                    (op.scope, &state.workspace_path),
                    requested_iso,
                    false,
                    (request.target_repo.as_deref(), request.base_ref.as_deref()),
                    request.runtime_spec.as_ref(),
                ) {
                    Ok(Some(_)) => expects_worktree = true,
                    // Existing multi-repository selection creates a blocked reservation, never a running worker.
                    Err(error) if error.code == "TARGET_REPO_REQUIRED" => {
                        expects_worktree = true;
                        blocked_multi_repo = true;
                    }
                    Err(error) => return Err(MatterError::RuntimeRejected(error)),
                    Ok(None) => expects_worktree = false,
                }
            } else {
                supervisor
                    .admit_matter_dispatch(
                        (op.scope, &state.workspace_path),
                        "none",
                        true,
                        (request.target_repo.as_deref(), request.base_ref.as_deref()),
                        request.runtime_spec.as_ref(),
                    )
                    .map_err(MatterError::RuntimeRejected)?;
            }
            let workspace_binding = if expects_worktree {
                WorkspaceBinding::GitWorktree
            } else {
                WorkspaceBinding::InPlace
            };
            let task_kind = if read_only {
                TaskKind::Research
            } else if expects_worktree {
                TaskKind::Code
            } else {
                TaskKind::General
            };
            let delivery = request.delivery_contract.unwrap_or(if read_only {
                DeliveryContract::ResearchReport
            } else if !expects_worktree {
                DeliveryContract::ConditionalFix
            } else {
                DeliveryContract::CodePatch
            });
            let mut root = ExecutionContract::root_orthogonal(
                task_kind,
                if read_only {
                    AccessMode::ReadOnly
                } else {
                    AccessMode::WorkspaceWrite
                },
                workspace_binding,
                delivery,
                op.id,
            )?;
            if !blocked_multi_repo {
                root.validate_delivery(expects_worktree)?;
            } else {
                root.validate_delivery(true)?;
            }
            root.capability_ceiling
                .extend(request.required_capabilities.iter().cloned());
            Some(
                build_contract(None, ContractRequest::Dispatch(root), state.holds_lease)?
                    .get()
                    .clone(),
            )
        } else {
            None
        };
        let instruction = if let Some(root) = &contract {
            format!(
                "deliveryContract={}\n{}\n{}",
                json!(root.delivery()),
                super::contract::REPORT_FORMAT,
                request.instruction
            )
        } else {
            request.instruction.clone()
        };
        let publish = || {
            spec_files::publish_spec(&self.home, op.scope, &current, &instruction)
                .map(|spec| spec.relative_path)
        };
        let spec_path = match registered_spec {
            None if first.is_none() => Some(publish()?),
            other => other,
        };
        let mut criteria = Vec::new();
        let mut retry_blocked = false;
        let mut review_repo = None;
        let mut admitted = None;
        let reserve = self.mutate(op, &fingerprint, |tx| {
            let mut doc = checked(tx, id, versions)?;
            if let Some(t)=&first{
                if !initial(&doc){return Err(MatterError::Rejected("MATTER_TARGET_FROZEN"))}
                tx.require_start_command(id,&t.input_ref,t.token())?;
            }
            crate::orchestration::workbench::guard_matter(tx,id)?;
            require_active(&doc)?;
            if doc["needsYou"] == true || tx.has_dispatch_intent(id)? {
                return Err(MatterError::Rejected("SETTLEMENT_PENDING"));
            }
            let mut in_place_write = request.execution_mode == ExecutionMode::Write
                && request.isolation.as_deref() == Some("none");
            if let Some(session) = &request.session_id {
                let run = tx.run(id, session, request.expected_epoch.ok_or_else(invalid)?)?;
                retry_blocked = run["state"] == "blocked";
                in_place_write |= retry_blocked && request.execution_mode == ExecutionMode::Write
                    && run["deliveryBinding"]["requestedIsolation"] == "none";
                if (!retry_blocked && run["state"] != "settled")
                    || run["executionMode"] != request.execution_mode.as_str()
                    || run["briefRevision"] != doc["briefRevision"]
                    || (!retry_blocked && (request.target_repo.is_some() || request.base_ref.is_some() || request.isolation.is_some()))
                {
                    return Err(MatterError::Rejected("EXECUTION_CONFLICT"));
                }
            } else {
                criteria = criteria_from_brief(&doc)?;
            }
            let active: Vec<_> = tx.runs(id, 0, 100, true)?
                .into_iter().filter(|run| run["state"] != "blocked").collect();
            if in_place_write && active.iter().any(|run| run["executionMode"] == "read_only_review") {
                return Err(MatterError::Rejected("EXECUTION_CONFLICT"));
            }
            ensure_concurrency(&active, &request)?;
            if request.execution_mode == ExecutionMode::ReadOnlyReview {
                review_repo = active.iter().find(|run| run["executionMode"] == "write")
                    .and_then(|run| run["deliveryBinding"]["repoKey"].as_str()).map(str::to_owned);
            }
            let activity = op.record(tx, &doc, "run_dispatched", "", json!({
                "state":"requested", "targetRevision":doc["briefRevision"],
            }))?;
            tx.request_dispatch(id, &activity.activity_id, &json!({
                "briefRevision":doc["briefRevision"], "executionMode":request.execution_mode,
                "operationId":op.id, "sessionId":request.session_id, "expectedEpoch":request.expected_epoch,
                "executionContract":contract,
            }))?;
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            // Recovery discards pending intents as unadmitted. Publish the reservation
            // and its admission together so it cannot discard a live dispatch.
            let intent = tx.dispatch_intent(id, &activity.activity_id)?.ok_or(MatterStoreError::NotFound)?;
            if !tx.set_intent_state(intent.id, "pending", "dispatched")? {
                return Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"));
            }
            let result = receipt(&doc, &activity);
            admitted = Some((intent.id, doc));
            Ok(result)
        })?;
        if reserve.replay {
            if reserve.receipt["rejection"] == "EXECUTION_CRITERIA_LIMIT" {
                return Err(MatterError::Rejected("EXECUTION_CRITERIA_LIMIT"));
            }
            if reserve.receipt["run"].is_null() {
                return Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"));
            }
            return Ok(reserve);
        }
        let (intent, doc) = admitted.ok_or(MatterStoreError::NotFound)?;
        // A rejected or replayed bound command must never publish a specification.
        let spec_path = match spec_path {
            Some(path) => path,
            None => match publish() {
                Ok(path) => path,
                Err(error) => {
                    self.store.write(op.scope, |tx| -> Result<()> {
                        tx.set_intent_state(intent, "dispatched", "unknown")?;
                        Ok(())
                    })?;
                    return Err(error);
                }
            },
        };
        let brief_revision = doc["briefRevision"].as_u64().ok_or_else(invalid)?;
        let activity_id = reserve.receipt["activityId"].as_str().ok_or_else(invalid)?;
        let engine_hint = request
            .runtime_spec
            .as_ref()
            .map(|s| s.instance_id.as_str());
        let worker_title =
            peer_state_kernel::derive_worker_title(&peer_state_kernel::WorkerTitleInput {
                explicit_worker_title: request.worker_title.as_deref(),
                matter_title: doc["title"].as_str(),
                instruction: Some(&request.instruction),
                sibling_run_count: 1,
                engine_label: engine_hint,
                ..Default::default()
            });
        let binding = RunBinding {
            roster,
            requested_contract: contract,
            matter_id: id.to_owned(),
            operation_id: op.id.to_owned(),
            brief_revision,
            execution_mode: request.execution_mode.as_str(),
            review_commit: request.review_commit.clone(),
            context_handoff: None,
            handoff_commit: None,
            worker_title: Some(worker_title.clone()),
        };
        let target_repo = request.target_repo.as_deref().or(review_repo.as_deref());
        let effect = if let Some(session) = &request.session_id {
            if retry_blocked {
                supervisor.retry_matter_isolation(
                    op.scope,
                    session,
                    request.expected_epoch.ok_or_else(invalid)?,
                    &state.workspace_path,
                    (target_repo, request.base_ref.as_deref()),
                    binding,
                )
            } else {
                supervisor
                    .message_matter_session(
                        crate::MessageSessionRequest {
                            workspace_id: op.scope,
                            session_id: session,
                            text: &request.instruction,
                            intent: "followup",
                            expected_epoch: request.expected_epoch,
                            anchor_message_ids: anchors.clone(),
                            worker_model_selection: Some(state.worker_model_selection.clone()),
                            holds_lease: true,
                        },
                        binding,
                        request.handoff,
                        crate::supervisor::SessionMessageSender::ParentBot,
                    )
                    .map(|sent| sent.summary)
            }
        } else {
            let read_only = request.execution_mode != ExecutionMode::Write;
            supervisor.spawn_matter_session(
                crate::SpawnSessionRequest {
                    workspace_id: op.scope.to_owned(),
                    workspace_path: state.workspace_path.clone(),
                    parent_conversation_id: coordination_parent,
                    anchor_message_ids: anchors,
                    input_id: state.current_input_id.clone(),
                    surface: supervisor.surface_str().to_owned(),
                    title: worker_title.chars().take(60).collect(),
                    brief: worker_brief(
                        &doc,
                        &instruction,
                        Some(&spec_path),
                        spec_files::absolute_artifact(&self.home, id, &spec_path).as_deref(),
                    ),
                    kind: if request.execution_mode == ExecutionMode::ReadOnlyResearch {
                        "research"
                    } else {
                        "code"
                    }
                    .to_owned(),
                    read_only,
                    resource_tags: request.resource_tags.clone(),
                    required_capabilities: request.required_capabilities.clone(),
                    success_criteria: criteria,
                    priority: "normal".to_owned(),
                    depends_on: vec![],
                    supersedes: None,
                    objective_id: None,
                    isolation: request
                        .isolation
                        .clone()
                        .unwrap_or_else(|| "auto".to_owned()),
                    target_repo: target_repo.map(str::to_owned),
                    base_ref: request.base_ref.clone(),
                    runtime_spec: request.runtime_spec,
                    worker_model_selection: state.worker_model_selection.clone(),
                },
                binding,
                request.require_independent_verifier,
                request.handoff,
            )
        };
        let summary = match effect {
            Ok(summary) => summary,
            Err(error) => {
                self.store.write(op.scope, |tx| -> Result<()> {
                    tx.set_intent_state(intent, "dispatched", "unknown")?;
                    Ok(())
                })?;
                return Err(MatterError::Rejected(error.code));
            }
        };
        let plan = supervisor
            .find_plan_by_session(op.scope, &summary.session_id)
            .ok_or(MatterStoreError::NotFound)?;
        let run = run_fact(
            &plan,
            &summary,
            request.execution_mode.as_str(),
            brief_revision,
        );
        let result =
            self.finish_dispatch(op.scope, op.id, id, intent, activity_id, (&plan, &run))?;
        if request.session_id.as_deref() == Some(&summary.session_id) {
            state.messaged_session_ids.push(summary.session_id);
        } else {
            state.spawned_session_ids.push(summary.session_id);
        }
        Ok(result)
    }

    pub(super) fn finish_dispatch(
        &self,
        scope: &str,
        operation: &str,
        id: &str,
        intent: i64,
        activity: &str,
        (plan, run): (&Value, &Value),
    ) -> Result<MatterCommit> {
        let op = Operation {
            scope,
            id: operation,
            actor: Actor::Host,
            memory_refs: &[],
        };
        let (commit, started) = self.store.write(scope, |tx| -> Result<_> {
            let mut doc = tx.get(id)?;
            let versions = current_versions(&doc);
            let reservation = tx
                .dispatch_intent(id, activity)?
                .ok_or(MatterStoreError::NotFound)?;
            let session = run["sessionId"].as_str().ok_or_else(invalid)?;
            let epoch = run["followUpEpoch"].as_u64().ok_or_else(invalid)?;
            // A foreground pump can reconcile the published plan before its
            // dispatcher returns. Only the same committed effect is replayable.
            if reservation.state == "settled" {
                let receipt = tx
                    .dispatch_receipt(operation, id)?
                    .filter(|receipt| {
                        reservation.id == intent
                            && reservation.payload["operationId"] == operation
                            && receipt["run"]["sessionId"] == session
                            && receipt["run"]["followUpEpoch"] == epoch
                            && receipt["run"]["planId"] == run["planId"]
                            && receipt["run"]["attemptId"] == run["attemptId"]
                    })
                    .ok_or(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"))?;
                return Ok((
                    MatterCommit {
                        receipt,
                        replay: true,
                    },
                    None,
                ));
            }
            let new_run = reservation.payload["sessionId"].as_str() != Some(session);
            let mut bound_run = run.clone();
            if new_run && !reservation.payload["executionContract"].is_null() {
                use super::contract::{ExecutionContract, Isolation};
                let mut frozen: ExecutionContract =
                    parse(reservation.payload["executionContract"].clone())?;
                let binding = &plan["deliveryBinding"];
                frozen.target_repo = binding["repoKey"].as_str().map(str::to_owned);
                frozen.base_ref = binding["baselineCommit"].as_str().map(str::to_owned);
                frozen.isolation = if binding["worktreePath"].is_string() {
                    Isolation::Worktree
                } else {
                    Isolation::None
                };
                bound_run["executionContract"] = json!(frozen);
            }
            if plan["preparationAttempt"].is_u64() {
                let recorded = tx.run(id, session, epoch)?;
                if recorded["planId"] != run["planId"]
                    || (run["state"] == "blocked" && recorded["state"] != "blocked")
                {
                    return Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"));
                }
            } else {
                tx.link_run(id, session, epoch, &bound_run)?;
            }
            record_run_blocker(tx, id, run, None)?;
            if !tx.set_intent_state(intent, "dispatched", "settled")?
                && !tx.set_intent_state(intent, "unknown", "settled")?
            {
                return Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"));
            }
            let started = if new_run && run["state"] != "blocked" {
                let started = tx.append_matter_event(
                    id,
                    peer_store::matter::MatterEventDraft {
                        event_id: super::primitives::event_id(
                            &format!("{id}:{operation}"),
                            "dispatch-run",
                        ),
                        kind: "run_started".to_owned(),
                        author_role: "host".to_owned(),
                        author_id: "host".to_owned(),
                        run_id: Some(session.to_owned()),
                        reply_to_event_id: None,
                        blocking: false,
                        body: "Run recorded.".to_owned(),
                        payload_json: json!({"runId": session, "sessionId": session}).to_string(),
                        artifact_path: None,
                        artifact_sha256: None,
                        created_at: now(),
                    },
                )?;
                doc["latestSeq"] = json!(started.seq);
                Some(started)
            } else {
                None
            };
            let replaced_worker_wait =
                new_run && worker_wait_run(&doc).is_some_and(|waiting| waiting != session);
            let running_without_gate = (run["state"] == "running"
                || (run["state"] == "queued"
                    && doc["status"] == "pending"
                    && plan["checkpointRun"].is_string()))
                && doc["waiting"]["source"]["kind"] != "user_decision"
                && (!new_run || doc["status"] != "waiting");
            if doc["cancelSettling"] != true && (replaced_worker_wait || running_without_gate) {
                set_state(&mut doc, Status::InProgress, None)?;
            }
            let mut confirmed = op.record(tx, &doc, "run_dispatched", "", json!({
                "reservationActivityId":activity,"run":run,"targetRevision":run["briefRevision"],
            }))?;
            if run["state"] == "blocked" {
                tx.notify_task(
                    id,
                    &confirmed.activity_id,
                    &json!({"reason":"dispatch_blocked"}),
                )?;
            }
            let mut handoff = reservation.payload["runtimeHandoff"].clone();
            if handoff.is_object() {
                handoff["runId"] = run["planId"].clone();
                handoff["attemptId"] = run["attemptId"].clone();
                handoff["sessionId"] = run["sessionId"].clone();
                handoff["state"] = run["state"].clone();
                confirmed = op.record(tx, &doc, "runtime_handoff", "", handoff.clone())?;
            }
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            let mut result = receipt(&doc, &confirmed);
            result["run"] = run.clone();
            if handoff.is_object() {
                for field in ["runId", "attemptId", "handoffPackBytes"] {
                    result[field] = handoff[field].clone();
                }
            }
            tx.replace_operation_receipt(operation, id, &result)?;
            Ok((
                MatterCommit {
                    receipt: result,
                    replay: false,
                },
                started,
            ))
        })?;
        if let Some(started) = started {
            self.mirror_event(id, &started);
        }
        Ok(commit)
    }
}

pub(crate) fn criteria_from_brief(doc: &Value) -> Result<Vec<crate::SpawnCriterion>> {
    let done: DoneMeans = parse(doc["doneMeans"].clone())?;
    let criteria = match done {
        DoneMeans::Text(text) => vec![("matter".to_owned(), text)],
        DoneMeans::Items(items) => items
            .into_iter()
            .filter(|item| item.status != CriterionStatus::Waived)
            .map(|item| (item.id, item.text))
            .collect(),
    };
    if !(1..=MAX_MATTER_CRITERIA).contains(&criteria.len()) {
        return Err(MatterError::Rejected("EXECUTION_CRITERIA_LIMIT"));
    }
    Ok(criteria
        .into_iter()
        .map(|(id, description)| crate::SpawnCriterion {
            id: Some(id),
            kind: "model_review".to_owned(),
            description,
            command: None,
            path: None,
            expect: None,
        })
        .collect())
}

pub(super) fn rejected_initial_dispatch(doc: &Value, payload: &Value) -> bool {
    payload.get("sessionId") == Some(&Value::Null)
        && payload.get("expectedEpoch") == Some(&Value::Null)
        && payload["briefRevision"].is_number()
        && doc["briefRevision"] == payload["briefRevision"]
        && matches!(
            criteria_from_brief(doc),
            Err(MatterError::Rejected("EXECUTION_CRITERIA_LIMIT"))
        )
}

pub(super) fn run_started_at(plan: &Value, epoch: u64) -> Option<&str> {
    let Some(previous) = epoch.checked_sub(1) else {
        return plan["createdAt"].as_str();
    };
    // Checkpoint reuse archives the previous epoch at the exact instant the
    // successor is queued. This is recorded even on plans written before Matter.
    plan["delegationOrigin"]["followUpHistory"]
        .as_array()?
        .iter()
        .find(|entry| entry["epoch"].as_u64() == Some(previous))?["archivedAt"]
        .as_str()
}

pub(super) fn worker_brief(
    doc: &Value,
    instruction: &str,
    spec_path: Option<&str>,
    absolute: Option<&Path>,
) -> String {
    spec_files::bounded_handoff_text(
        &spec_files::render_matter_spec(doc, instruction),
        spec_path.unwrap_or("spec.md"),
        absolute,
    )
}

/// Whether a ref belongs on the human Matter timeline.
/// Plan and task evidence stay complete for the verifier; this only drops process locators.
pub(super) fn is_human_timeline_evidence_ref(reference: &str) -> bool {
    let reference = reference.trim();
    !reference.is_empty()
        && !process_timeline_scheme(reference)
        && !machine_tool_archive(reference)
        && !machine_cache_basename(reference)
}

pub(super) fn human_timeline_evidence_refs(refs: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut kept = Vec::new();
    for reference in refs {
        let reference = reference.trim();
        if reference.is_empty() || !is_human_timeline_evidence_ref(reference) {
            continue;
        }
        if !kept.iter().any(|existing| existing == reference) {
            kept.push(reference.to_owned());
        }
    }
    kept
}

pub(super) fn retain_human_timeline_evidence(run: &mut Value) {
    let Some(current) = run.get("evidenceRefs").cloned() else {
        return;
    };
    run["evidenceRefs"] = json!(human_timeline_evidence_list(&current));
}

fn human_timeline_evidence_list(value: &Value) -> Vec<String> {
    human_timeline_evidence_refs(
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item.as_str().map(str::to_owned)),
    )
}

fn process_timeline_scheme(reference: &str) -> bool {
    let Some((scheme, _)) = reference.split_once("://") else {
        return false;
    };
    let scheme = scheme.to_ascii_lowercase();
    scheme == "tool-result"
        || scheme == "tool-attempt"
        || scheme == "working-plan"
        || (scheme.starts_with("local-") && scheme.ends_with("-artifact"))
}

fn machine_tool_archive(reference: &str) -> bool {
    let lowered = reference.to_ascii_lowercase();
    lowered.contains(".tool-results/") || lowered.contains(".tool-results\\")
}

fn machine_cache_basename(reference: &str) -> bool {
    let name = reference
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(reference)
        .to_ascii_lowercase();
    let stem = name
        .strip_suffix(".json")
        .or_else(|| name.strip_suffix(".txt"))
        .unwrap_or(&name);
    call_uuid_basename(stem) || hex_cache_basename(stem)
}

fn call_uuid_basename(stem: &str) -> bool {
    let Some(rest) = stem.strip_prefix("call-") else {
        return false;
    };
    let mut parts = rest.split('-');
    let widths = [8, 4, 4, 4, 12];
    widths.iter().all(|width| {
        parts.next().is_some_and(|part| {
            part.len() == *width && part.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    }) && parts.next().is_none()
}

fn hex_cache_basename(stem: &str) -> bool {
    (32..=64).contains(&stem.len()) && stem.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) use crate::session_projection::plan_verification_failed;

pub(super) const UNKNOWN_BLOCK_REASON: &str = "RUN_BLOCKED_REASON_UNAVAILABLE";

pub(super) fn run_block_reason(plan: &Value) -> Option<&str> {
    [
        &plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"],
        &plan["runner"]["blockedReason"],
        &plan["failure"]["code"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|reason| !reason.trim().is_empty())
}

pub(super) fn record_run_blocker(
    tx: &peer_store::matter::MatterWrite<'_>,
    matter_id: &str,
    run: &Value,
    previous: Option<&Value>,
) -> Result<()> {
    let Some(reason) = run["blockReason"].as_str() else {
        return Ok(());
    };
    if previous.is_some_and(|old| old["blockReason"] == reason) {
        return Ok(());
    }
    let run_id = run["sessionId"].as_str().ok_or_else(invalid)?;
    tx.append_matter_event(
        matter_id,
        peer_store::matter::MatterEventDraft {
            event_id: uuid::Uuid::new_v4().to_string(),
            kind: "progress".into(),
            author_role: "host".into(),
            author_id: "host".into(),
            run_id: Some(run_id.into()),
            reply_to_event_id: None,
            blocking: false,
            body: format!("Run blocked: {reason}"),
            payload_json: json!({
                "state":run["state"], "reason":reason, "code":run["failureCode"],
                "followUpEpoch":run["followUpEpoch"],
            })
            .to_string(),
            artifact_path: None,
            artifact_sha256: None,
            created_at: now(),
        },
    )?;
    Ok(())
}

pub(super) fn run_fact(
    plan: &Value,
    summary: &crate::WorkSessionSummary,
    mode: &str,
    brief_revision: u64,
) -> Value {
    let phase = summary.phase.as_str();
    let host_status = if phase == "verifying" {
        "verifying"
    } else if summary.status == "result_ready" && plan_verification_failed(plan) {
        "verification_failed"
    } else {
        summary.status.as_str()
    };
    let state = match (host_status, phase) {
        ("awaiting_outcome" | "interrupted", _) | (_, "awaiting_outcome") => "unknown",
        ("stopping", _) => "stopping",
        ("blocked", _) => "blocked",
        (
            "result_ready"
            | "accepted"
            | "failed"
            | "cancelled"
            | "superseded"
            | "verification_failed",
            _,
        ) => "settled",
        ("waiting_user" | "waiting_agent" | "awaiting_approval" | "paused", _) => "waiting",
        (_, "queued") => "queued",
        _ => "running",
    };
    let epoch = summary.follow_up_epoch.unwrap_or_default();
    let mut run = json!({
        "sessionId":summary.session_id,"followUpEpoch":epoch,
        "workspaceId":summary.workspace_id,"planId":summary.plan_id,
        "workerConversationId":plan["delegationOrigin"]["workerConversationId"],
        "role":"worker","executionMode":mode,"state":state,"hostStatus":host_status,
        "phase":phase,"updatedAt":plan["updatedAt"],"failureCode":plan["failure"]["code"],
        "approvalId":summary.approval_id,
        "startedAt":run_started_at(plan, epoch),"endedAt": if matches!(state, "settled" | "unknown" | "blocked") { plan["updatedAt"].clone() } else { Value::Null },
        "supersedesSessionId":plan["delegationOrigin"]["supersedes"],
        "git":git_lineage(plan), "briefRevision":brief_revision,
    });
    run["deliveryValidity"] = plan["deliveryValidity"].clone();
    if plan["verificationV2"].is_object() {
        run["verificationV2"] = plan["verificationV2"].clone();
    } else if plan["verificationReport"].is_object() {
        run["legacyVerification"] = json!(crate::supervisor::gate::verdict(
            &plan["verificationReport"]
        ));
    }
    if state == "unknown" {
        run["failureStage"] = json!("outcome_unknown");
    } else if host_status == "verification_failed" {
        run["failureStage"] = json!("verification");
    } else if let Some(diagnostic) = plan["failure"]["diagnostic"].as_object() {
        for key in [
            "failureStage",
            "failureReasonCode",
            "deliveryReasonCode",
            "deliveryReportBytes",
            "failureSummary",
            "workerDenial",
        ] {
            if let Some(value) = diagnostic.get(key) {
                run[key] = value.clone();
            }
        }
    }
    if plan["delegationOrigin"]["workerDiagnostic"].is_object() {
        run["workerDiagnostic"] = plan["delegationOrigin"]["workerDiagnostic"].clone();
    }
    if state == "unknown" && run["failureCode"].is_null() {
        run["failureCode"] = plan["runner"]["blockedReason"].clone();
    }
    if let Some(attempt) = plan["delegationOrigin"]["initialAttemptId"]
        .as_str()
        .filter(|_| epoch == 0)
    {
        run["attemptId"] = json!(attempt);
    }
    if let Some(identity) = crate::session_projection::frozen_runtime_identity(plan) {
        run["runtimeIdentity"] = identity.clone();
        run["attemptId"] = identity["attemptId"].clone();
    }
    let selection = &plan["delegationOrigin"]["workerRuntimeSelection"];
    for (key, value) in [
        ("engine", &selection["manifestId"]),
        ("model", &selection["binding"]["model"]),
        ("effort", &selection["binding"]["effort"]),
    ] {
        if let Some(value) = value.as_str() {
            run[key] = json!(value);
        }
    }
    if let Some(mut binding) = crate::session_projection::session_delivery_binding(plan) {
        binding["branch"] = plan["deliveryBinding"]["branch"].clone();
        binding["baselineCommit"] = plan["deliveryBinding"]["baselineCommit"].clone();
        run["worktreeIdentity"] = json!(
            binding["worktreePath"]
                .as_str()
                .and_then(|path| peer_store::matter::matter_directory_identity(Path::new(path)))
        );
        run["deliveryBinding"] = binding;
    }
    if matches!(summary.status.as_str(), "result_ready" | "accepted") {
        run["resultRevision"] = review::result_revision(plan).clone();
        run["resultAt"] = plan["workerResultAt"].clone();
        run["candidateVerifierOutcome"] = plan["delegationOrigin"]["independentVerifier"].clone();
        run["candidateMainTreeDirty"] = plan["deliveryBinding"]["mainTreeDirty"].clone();
        run["resultClean"] = plan["matterResultGit"]["clean"].clone();
        run["resultCommit"] = plan["matterResultGit"]["commit"].as_str().map_or_else(
            || plan["deliveryReview"]["snapshot"]["taskHead"].clone(),
            |commit| json!(commit),
        );
        run["evidenceRefs"] = json!(human_timeline_evidence_refs(review::result_evidence(plan)));
        run["acceptance"] = plan["resultAcceptance"].clone();
    }
    let isolation_blocked = plan["deliveryBinding"]["isolationDiagnostic"].is_object();
    if state == "blocked" || (state == "waiting" && isolation_blocked) {
        let reason = crate::runner::clip_utf8_bytes(
            run_block_reason(plan).unwrap_or(UNKNOWN_BLOCK_REASON),
            160,
        );
        run["blockReason"] = json!(reason);
        if run["failureCode"]
            .as_str()
            .is_none_or(|code| code.trim().is_empty())
        {
            run["failureCode"] = run["blockReason"].clone();
        }
        if state == "blocked" && isolation_blocked {
            run["nextAction"] = json!("retry-isolation");
        }
    }
    run
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn frozen_engine_survives_profile_rebinding_in_sessions_approvals_and_matter() {
        use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeKind};
        use peer_store::{ApprovalStore, HostApproval};

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Runtime history"))
            .unwrap();
        let scope = &entry.workspace_id;
        host.ensure_lease(scope).unwrap();
        let parent = profile.agent_conversation_id.as_deref().unwrap();
        // Imported fixture simulates a frozen external run without admitting one on this machine.
        let profile_path = host.profiles().profile_file(scope);
        let mut imported = json!(profile);
        imported["runtimeBinding"] = json!({"kind":"codex"});
        std::fs::write(&profile_path, imported.to_string()).unwrap();
        assert_eq!(
            host.profiles()
                .read(scope)
                .unwrap()
                .runtime_binding
                .unwrap()
                .kind,
            RuntimeKind::Codex
        );

        let service = MatterService::new(home.path());
        let opened = service
            .create_user(
                scope,
                "create",
                Brief {
                    title: "Preserve the executor".into(),
                    goal: "Read the recorded engine from history".into(),
                    constraints: vec![],
                    done_means: DoneMeans::Text("Review recorded runs".into()),
                },
            )
            .unwrap();
        let matter = matter_id(&opened.receipt).unwrap();
        let frozen = json!({
            "runRuntimeKind":"codex","runtimeInstanceId":"local:codex","model":"fixture-model",
            "effort":"high","runId":"plan-matter-frozen","turnId":"turn","attemptId":"attempt"
        });
        let at = "2026-12-05T00:00:00.000Z";
        for (plan_id, session_id) in [
            ("plan-matter-frozen", "run-frozen"),
            ("plan-matter-old", "run-old"),
            ("plan-matter-bad", "run-bad"),
        ] {
            let mut plan = json!({
                "planId":plan_id,"title":session_id,"status":"in_progress","createdAt":at,"updatedAt":at,
                "tasks":[],"runner":{"status":"running"},
                "delegationOrigin":{"workspaceId":scope,"sessionId":session_id,"parentConversationId":parent,
                    "phase":"running","matterId":matter,"matterExecutionMode":"read_only_review","matterBriefRevision":1,"followUpEpoch":0},
            });
            if plan_id == "plan-matter-frozen" {
                plan["delegationOrigin"]["runtimeAdmission"] = json!({"epoch":0,"identity":frozen});
            } else if plan_id == "plan-matter-bad" {
                plan["delegationOrigin"]["runtimeAdmission"] =
                    json!({"identity":{"runRuntimeKind":""}});
            }

            ApprovalStore::new(home.path())
                .open(
                    &HostApproval {
                        approval_id: session_id,
                        workspace_id: Some(scope),
                        conversation_id: parent,
                        stream_id: "turn",
                        plan_id: Some(plan_id),
                        session_id: Some(session_id),
                        capability_id: "local.shell.exec",
                        args_digest: &"0".repeat(64),
                        policy_revision: "revision",
                        created_at: at,
                        deadline_at: None,
                    },
                    None,
                )
                .unwrap();
            use peer_store::matter::v10::{DispatchPreparation, WorkerCheckpoint};
            let token = service
                .store
                .write(scope, |tx| {
                    tx.begin_worker_preparation(DispatchPreparation {
                        operation: session_id,
                        matter,
                        session: session_id,
                        epoch: 0,
                        attempt: 1,
                        brief_revision: 1,
                    })
                })
                .unwrap();
            let mut run = run_fact(
                &plan,
                &host.supervisor().summarize(&plan),
                "read_only_review",
                1,
            );
            run["state"] = json!("queued");
            run["attemptNo"] = json!(1);
            run["isolation"] = json!("none");
            run["executionContract"] = json!({"execution_mode":"read_only_research","kind":"review","isolation":"none","deliveryContract":"research_report"});
            let c = WorkerCheckpoint {
                plan_id: plan_id.to_owned(),
                version: 0,
                resume: json!({"createdAt":at,"parentConversationId":parent,"runtimeAdmission":plan["delegationOrigin"]["runtimeAdmission"]}),
                progress: json!({"phase":"running","updatedAt":at,"runner":{"status":"running"}}),
            };
            service
                .store
                .write(scope, |tx| tx.reserve_prepared_worker(token, &run, &c))
                .unwrap();
        }

        for expected_kind in [RuntimeKind::Codex, RuntimeKind::Peer] {
            assert_eq!(
                host.profiles()
                    .read(scope)
                    .unwrap()
                    .runtime_binding
                    .unwrap()
                    .kind,
                expected_kind
            );
            let sessions = crate::session_projection::list_sessions_projected(
                home.path(),
                Some(scope),
                None,
                None,
                None,
                None,
            );
            let cards = crate::cards::project_workspace_cards(home.path(), scope, &[], at).unwrap();
            let attention = host
                .directory()
                .list_attention(
                    Some(scope),
                    &std::collections::HashMap::from([(
                        scope.clone(),
                        host.supervisor().list_bot_sessions(scope),
                    )]),
                )
                .unwrap();
            let matter_detail = MatterService::new(home.path())
                .get(scope, matter, &DetailPage::default())
                .unwrap();
            for (session_id, expected) in [
                ("run-frozen", Some(&frozen)),
                ("run-old", None),
                ("run-bad", None),
            ] {
                let summary = sessions
                    .iter()
                    .find(|row| row["sessionId"] == session_id)
                    .unwrap();
                let detail = crate::session_projection::get_session_projected(
                    home.path(),
                    session_id,
                    Some("report"),
                )
                .unwrap();
                let card = cards
                    .iter()
                    .find(|row| row["refs"]["approvalId"] == session_id)
                    .unwrap();
                let run = matter_detail["runs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["sessionId"] == session_id)
                    .unwrap();
                let attention_card = attention
                    .iter()
                    .find_map(|item| {
                        item.card
                            .as_ref()
                            .filter(|card| card["refs"]["approvalId"] == session_id)
                    })
                    .unwrap();
                assert_eq!(card, attention_card);
                for row in [summary, &detail, card, run] {
                    assert_eq!(row.get("runtimeIdentity"), expected, "{row}");
                }
            }
            if expected_kind == RuntimeKind::Codex {
                host.profiles()
                    .set_runtime_binding(scope, Some(RuntimeBinding::default()))
                    .unwrap();
            }
        }
        let mut plan = host
            .supervisor()
            .find_plan_by_session(scope, "run-frozen")
            .unwrap();
        plan["delegationOrigin"]["followUpEpoch"] = json!(1);
        let next = run_fact(
            &plan,
            &host.supervisor().summarize(&plan),
            "read_only_review",
            1,
        );
        assert!(
            next.get("runtimeIdentity").is_none(),
            "queued follow-up must wait for its own admission"
        );
    }

    #[test]
    fn invalid_execution_criteria_leave_no_reservation_and_recover_old_rejections() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Dispatch"))
            .unwrap();
        let scope = &entry.workspace_id;
        host.ensure_lease(scope).unwrap();
        let parent = profile.agent_conversation_id.as_deref().unwrap();
        let service = MatterService::new(home.path());
        let mut old_brief = Brief {
            title: "Run a checklist".into(),
            goal: "Verify the result".into(),
            constraints: vec![],
            done_means: DoneMeans::Items(
                (0..9)
                    .map(|i| Criterion {
                        id: format!("check-{i}"),
                        text: format!("Check {i}"),
                        status: CriterionStatus::Open,
                        waiver_receipt_ref: None,
                    })
                    .collect(),
            ),
        };
        assert!(matches!(
            service.create_user(scope, "oversized", old_brief.clone()),
            Err(MatterError::Rejected("EXECUTION_CRITERIA_LIMIT"))
        ));
        let archive = old_brief.done_means.clone();
        old_brief.done_means = DoneMeans::Text("Check the result".into());
        let opened = service.create_user(scope, "create", old_brief).unwrap();
        let id = matter_id(&opened.receipt).unwrap();
        let original = MatterVersions {
            revision: 1,
            brief_revision: Some(1),
        };
        // Pre-upgrade documents can still contain the original nine criteria.
        service
            .store
            .write(scope, |tx| -> Result<()> {
                let mut doc = tx.get(id)?;
                doc["doneMeans"] = json!(archive);
                tx.replace(id, original, &doc)?;
                Ok(())
            })
            .unwrap();
        let op = Operation {
            scope,
            id: "dispatch",
            actor: Actor::MainBot("input"),
            memory_refs: &[],
        };
        let request = || Dispatch {
            delivery_contract: Some(peer_protocol::projection::DeliveryContract::ConditionalFix),
            execution_mode: ExecutionMode::Write,
            instruction: "Run the checks".into(),
            worker_title: None,
            resource_tags: Vec::new(),
            required_capabilities: vec![],
            session_id: None,
            expected_epoch: None,
            review_commit: None,
            require_independent_verifier: false,
            isolation: None,
            target_repo: None,
            base_ref: None,
            profile: None,
            frozen_profile: None,
            runtime_spec: None,
            handoff: None,
        };
        let dispatch = |state: &mut crate::provider::TurnExecutionState| {
            service.dispatch_run(host.supervisor(), state, &op, id, original, request())
        };
        let mut state = crate::provider::TurnExecutionState {
            holds_lease: false,
            current_input_anchors: vec!["input".into()],
            workspace_path: workspace.path().to_owned(),
            ..Default::default()
        };
        assert!(matches!(
            dispatch(&mut state),
            Err(MatterError::Rejected("invalid_execution_contract"))
        ));
        let mut leased = crate::provider::TurnExecutionState {
            holds_lease: true,
            ..state
        };
        assert!(matches!(
            dispatch(&mut leased),
            Err(MatterError::Rejected("EXECUTION_CRITERIA_LIMIT"))
        ));
        assert!(service.outbox(scope).unwrap().is_empty());
        let detail = || service.get(scope, id, &DetailPage::default()).unwrap();
        assert_eq!(detail()["matter"]["revision"], 1);
        assert!(host.supervisor().list_workspace_plans(scope).is_empty());

        // Recreate the previously persisted pre-effect reservation, with its original operation receipt.
        service.mutate(&op, &json!(["dispatch",id,original.revision,request()]), |tx| {
            let mut doc = tx.get(id)?;
            let activity = op.record(tx, &doc, "run_dispatched", "", json!({"state":"requested"}))?;
            tx.request_dispatch(id, &activity.activity_id, &json!({
                "briefRevision":1, "executionMode":"write", "operationId":op.id, "sessionId":null, "expectedEpoch":null,
            }))?;
            let intent = tx.dispatch_intent(id, &activity.activity_id)?.unwrap();
            assert!(tx.set_intent_state(intent.id, "pending", "dispatched")?);
            assert!(tx.set_intent_state(intent.id, "dispatched", "unknown")?);
            bump(&mut doc, true);
            tx.replace(id, original, &doc)?;
            Ok(receipt(&doc, &activity))
        }).unwrap();
        assert!(service.has_work(scope));
        let recovered = service.pump(host.supervisor(), scope, parent).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0]["rejection"], "EXECUTION_CRITERIA_LIMIT");
        assert_eq!(
            detail()["activities"].as_array().unwrap().last().unwrap()["payload"]["state"],
            "rejected"
        );
        assert!(!service.has_work(scope));
        assert!(
            service
                .pump(host.supervisor(), scope, parent)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            dispatch(&mut leased),
            Err(MatterError::Rejected("EXECUTION_CRITERIA_LIMIT"))
        ));
        let cancelled = service
            .cancel(
                scope,
                "cancel",
                id,
                current_versions(&detail()["matter"]),
                "Stop",
            )
            .unwrap();
        assert_eq!(cancelled.receipt["status"], "cancelled");
    }

    #[test]
    fn adr144_matter_dispatch_blocks_retries_and_enforces_one_write_plus_one_review() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(4)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Matter Worktrees"))
            .unwrap();
        let scope = &entry.workspace_id;
        host.ensure_lease(scope).unwrap();
        let lease_epoch = host.lease_epoch(scope).expect("host lease epoch");
        let mut heads = Vec::new();
        for name in ["Peer-Agent", "Peer-Knowledge"] {
            let repo = workspace.path().join(name);
            std::fs::create_dir(&repo).unwrap();
            let git = |args: &[&str]| {
                let output = Command::new("git")
                    .current_dir(&repo)
                    .args(args)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "git {args:?}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                String::from_utf8(output.stdout).unwrap().trim().to_owned()
            };
            git(&["init", "-b", "main"]);
            git(&[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-m",
                name,
            ]);
            heads.push(git(&["rev-parse", "HEAD"]));
        }

        host.heartbeat_logical_input(scope, &lease_epoch).unwrap();
        let service = MatterService::new(home.path());
        let opened = service
            .create_user(
                scope,
                "matter",
                Brief {
                    title: "Test worktrees".into(),
                    goal: "Verify the dispatch boundaries".into(),
                    constraints: vec![],
                    done_means: DoneMeans::Text("Run correct checks".into()),
                },
            )
            .unwrap();
        let id = matter_id(&opened.receipt).unwrap();
        let detail = |matter_id: &str| {
            service
                .get(scope, matter_id, &DetailPage::default())
                .unwrap()
        };
        let mut state = crate::provider::TurnExecutionState {
            holds_lease: true,
            current_input_anchors: vec!["input".into()],
            workspace_path: workspace.path().to_owned(),
            conversation_id: profile.agent_conversation_id.clone().unwrap(),
            ..Default::default()
        };
        let mut dispatch = |matter_id: &str, operation: &str, run: Value| {
            service.dispatch_run(
                host.supervisor(),
                &mut state,
                &Operation {
                    scope,
                    id: operation,
                    actor: Actor::MainBot("input"),
                    memory_refs: &[],
                },
                matter_id,
                current_versions(&detail(matter_id)["matter"]),
                parse(run).unwrap(),
            )
        };
        let pending_cancel = service
            .create_user(
                scope,
                "cancel-matter",
                Brief {
                    title: "Cancel the blocked work".into(),
                    goal: "Settle without a Worker".into(),
                    constraints: vec![],
                    done_means: DoneMeans::Text("Close the blocked run".into()),
                },
            )
            .unwrap();
        let cancel_id = matter_id(&pending_cancel.receipt).unwrap();
        let pending = dispatch(
            cancel_id,
            "cancel-blocked",
            json!({"executionMode":"write","isolation":"worktree","instruction":"Update a repo"}),
        )
        .unwrap();
        let cancelled_session = pending.receipt["run"]["sessionId"].as_str().unwrap();
        assert_eq!(pending.receipt["run"]["state"], "blocked");
        // Simulate the second finisher after recovery won the commit race.
        let intent = service
            .require_query(
                scope,
                peer_store::matter::MatterQuery::latest_dispatch_intent(cancel_id),
            )
            .map(Option::unwrap)
            .unwrap();
        let plan = host
            .supervisor()
            .find_plan_by_session(scope, cancelled_session)
            .unwrap();
        let finish = |run: &Value| {
            service.finish_dispatch(
                scope,
                "cancel-blocked",
                cancel_id,
                intent.id,
                &intent.activity_id,
                (&plan, run),
            )
        };
        let replay = finish(&pending.receipt["run"]).unwrap();
        assert!(replay.replay);
        assert_eq!(replay.receipt, pending.receipt);
        let mut wrong_epoch = pending.receipt["run"].clone();
        wrong_epoch["followUpEpoch"] = json!(1);
        assert!(matches!(
            finish(&wrong_epoch),
            Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"))
        ));
        assert_eq!(
            detail(cancel_id)["matter"]["revision"],
            pending.receipt["revision"]
        );
        service
            .cancel(
                scope,
                "cancel",
                cancel_id,
                current_versions(&detail(cancel_id)["matter"]),
                "Withdraw blocked work",
            )
            .unwrap();
        // Selection never started an execution. Cancellation is complete in the command.
        assert_ne!(detail(cancel_id)["matter"]["cancelSettling"], true);
        assert_eq!(detail(cancel_id)["matter"]["status"], "cancelled");
        assert!(plan["checkpointRun"].is_null());
        assert!(
            !home
                .path()
                .join("goal-plans")
                .join(format!("{}.json", plan["planId"].as_str().unwrap()))
                .exists()
        );
        let parent = profile.agent_conversation_id.as_deref().unwrap();
        for _ in 0..2 {
            service.pump(host.supervisor(), scope, parent).unwrap();
        }
        assert_eq!(detail(cancel_id)["matter"]["status"], "cancelled");
        assert_eq!(detail(cancel_id)["runs"][0]["hostStatus"], "cancelled");
        let cancelled = host
            .supervisor()
            .find_plan_by_session(scope, cancelled_session)
            .unwrap();
        assert!(cancelled["delegationOrigin"]["workerConversationId"].is_null());

        let blocked = dispatch(
            id,
            "blocked",
            json!({"executionMode":"write","isolation":"worktree","instruction":"Update Peer-Agent"}),
        )
        .unwrap()
        .receipt;
        let run = &blocked["run"];
        assert_eq!(run["state"], "blocked");
        assert_eq!(run["hostStatus"], "blocked");
        assert_eq!(
            run["deliveryBinding"]["isolationDiagnostic"]["reasonCode"],
            "needs-target"
        );
        assert_eq!(
            run["deliveryBinding"]["isolationDiagnostic"]["candidates"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(run["deliveryBinding"].get("effectiveIsolation").is_none());
        assert!(
            host.supervisor()
                .promote_queued(scope, true)
                .unwrap()
                .start
                .is_empty()
        );

        host.heartbeat_logical_input(scope, &lease_epoch).unwrap();
        let write = dispatch(
            id,
            "correct",
            json!({"executionMode":"write","instruction":"Update Peer-Agent",
            "sessionId":run["sessionId"],"expectedEpoch":0,"targetRepo":"Peer-Agent"}),
        )
        .unwrap()
        .receipt;
        assert_eq!(write["run"]["sessionId"], run["sessionId"]);
        assert_eq!(
            write["run"]["deliveryBinding"]["effectiveIsolation"],
            "worktree"
        );
        assert_eq!(write["run"]["git"]["baseSha"], heads[0]);
        let review_request = json!({"executionMode":"read_only_review","instruction":"Review the frozen baseline",
            "reviewCommit":heads[0]});
        let review = dispatch(id, "review", review_request.clone())
            .unwrap()
            .receipt;
        assert_eq!(review["run"]["deliveryBinding"]["repoKey"], "Peer-Agent");
        assert_eq!(review["run"]["deliveryBinding"]["baseSha"], heads[0]);
        assert_ne!(
            write["run"]["deliveryBinding"]["executionRoot"],
            review["run"]["deliveryBinding"]["executionRoot"]
        );
        assert!(matches!(
            dispatch(
                id,
                "other-write",
                json!({"executionMode":"write","instruction":"Write again","targetRepo":"Peer-Knowledge"})
            ),
            Err(MatterError::Rejected("EXECUTION_CONFLICT"))
        ));
        assert!(matches!(
            dispatch(id, "other-review", review_request),
            Err(MatterError::Rejected("EXECUTION_CONFLICT"))
        ));
        let start = host.supervisor().promote_queued(scope, true).unwrap().start;
        assert_eq!(start.len(), 2);
        assert!(start.contains(&write["run"]["sessionId"].as_str().unwrap().to_owned()));
        assert!(start.contains(&review["run"]["sessionId"].as_str().unwrap().to_owned()));
        host.heartbeat_logical_input(scope, &lease_epoch).unwrap();
        use peer_store::matter::v10 as db;
        let now = chrono::Utc::now().timestamp_millis();
        let sessions =
            [&write, &review].map(|receipt| receipt["run"]["sessionId"].as_str().unwrap());
        let leases = sessions.map(|session| {
            service
                .store
                .acquire_worker_run_lease(scope, id, session, 0, now)
                .unwrap()
        });
        let mut kernel = db::MatterKernelV10::open_live(home.path()).unwrap();
        let writer = kernel.workspace_writer_state(scope).unwrap().unwrap();
        let fence = db::Fence {
            workspace: scope,
            owner: &writer.owner,
            generation: writer.generation,
            now,
        };
        let mut results = Vec::new();
        for lease in &leases {
            let ctx = kernel
                .read_task_turn_context(scope, id, &lease.run_id, 0, None, 0)
                .unwrap();
            assert!(ctx.authority.current_slot);
            assert_eq!(
                ctx.authority.matter.active_run_id.as_deref(),
                Some(sessions[0])
            );
            let run = db::Run {
                matter: id,
                run: &lease.run_id,
                epoch: 0,
                version: ctx.authority.run.version,
            };
            assert!(
                kernel
                    .post_notice(
                        db::Operation {
                            key: "stale",
                            fence
                        },
                        db::Run { epoch: 1, ..run },
                        &json!({})
                    )
                    .is_err()
            );
            assert!(
                kernel
                    .post_notice(
                        db::Operation {
                            key: "wrong-matter",
                            fence
                        },
                        db::Run {
                            matter: cancel_id,
                            ..run
                        },
                        &json!({})
                    )
                    .is_err()
            );
            let evidence = || db::Evidence {
                report_digest: "fixture-report",
                commit: None,
                evidence_refs: vec!["verified".into()],
                outcome: "completed",
                lease_token: lease.fencing_token,
            };
            let result = kernel
                .settle_run(
                    db::Operation {
                        key: &format!("settle-{}", lease.run_id),
                        fence,
                    },
                    run,
                    evidence(),
                )
                .unwrap();
            assert_eq!(
                kernel
                    .settle_run(
                        db::Operation {
                            key: &format!("replay-{}", lease.run_id),
                            fence
                        },
                        run,
                        evidence()
                    )
                    .unwrap(),
                result
            );
            let ctx = kernel
                .read_task_turn_context(scope, id, &lease.run_id, 0, Some(1), 0)
                .unwrap();
            assert_eq!(ctx.target.unwrap().kind, "settled");
            assert_eq!(ctx.result.unwrap().result_id, result);
            results.push(result);
        }
        assert_ne!(results[0], results[1]);
        assert!(!home.path().join("goal-plans/index.jsonl").exists());
    }

    #[test]
    fn real_worktree_allows_one_write_and_one_frozen_review() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init"]);
        git(&[
            "-c",
            "user.name=Matter Test",
            "-c",
            "user.email=matter@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "baseline",
        ]);
        let isolate = crate::worktree::GoalWorktreeAdapter::new(home.path(), None);
        let handle = isolate.prepare("write", &repo, None).unwrap();
        let actual = git_lineage(&json!({"deliveryBinding":{
            "executionIsolation":"worktree","targetWorkspacePath":repo,
            "worktreePath":handle.worktree_path,"branch":handle.branch,
            "targetBranch":handle.target_branch,"baselineCommit":handle.baseline_commit
        }}));
        assert_eq!(actual["isolation"], "worktree");
        assert_eq!(actual["baseSha"], handle.baseline_commit);
        let claimed = git_lineage(&json!({"deliveryBinding":{
            "executionIsolation":"worktree","targetWorkspacePath":repo,"worktreePath":repo,
            "branch":handle.branch,"baselineCommit":handle.baseline_commit
        }}));
        assert!(claimed["isolation"].is_null());
        let request = |mode, commit| Dispatch {
            delivery_contract: None,
            execution_mode: mode,
            instruction: "Check changes".into(),
            worker_title: None,
            resource_tags: Vec::new(),
            required_capabilities: Vec::new(),
            session_id: None,
            expected_epoch: None,
            review_commit: commit,
            require_independent_verifier: false,
            isolation: None,
            target_repo: None,
            base_ref: None,
            profile: None,
            frozen_profile: None,
            runtime_spec: None,
            handoff: None,
        };
        let shared = json!({"executionMode":"write","state":"running","git":claimed});
        let review = request(
            ExecutionMode::ReadOnlyReview,
            Some(handle.baseline_commit.clone()),
        );
        assert!(ensure_concurrency(std::slice::from_ref(&shared), &review).is_err());
        assert!(
            ensure_concurrency(&[shared], &request(ExecutionMode::ReadOnlyResearch, None)).is_ok()
        );
        let isolated = json!({"executionMode":"write","state":"running","git":actual});
        assert!(ensure_concurrency(std::slice::from_ref(&isolated), &review).is_ok());
        assert!(ensure_concurrency(&[isolated], &request(ExecutionMode::Write, None)).is_err());
        let checkout = isolate
            .prepare_frozen_review("review", &repo, &handle.baseline_commit)
            .unwrap();
        assert_ne!(checkout.worktree_path, handle.worktree_path);
        assert_eq!(checkout.baseline_commit, handle.baseline_commit);
    }

    #[test]
    fn run_fact_projects_human_timeline_refs_without_changing_plan_evidence() {
        let hash = "a".repeat(64);
        let other = "b".repeat(64);
        let archive = format!("/tmp/conversations/c.tool-results/{hash}.json");
        let archive_win = format!("C:\\tmp\\conversations\\c.tool-results\\{other}.json");
        let call = "tool-result://call-00491945-902c-46d4-aa1f-5b3c6b1e1234";
        let shell = "local-shell-artifact://handle/stdout";
        let report = "runs/run-1/report.md";
        let diff = "runs/run-1/diff.json";
        let file = "src/app.tsx";
        let plan = json!({
            "evidenceRefs": [archive, call, report],
            "verificationReport": {"evidenceRefs": [shell, diff]},
            "tasks": [{"taskId": "write", "evidenceRefs": [archive_win, file, "working-plan://plan-1"]}],
        });
        let before = plan.clone();
        let summary = crate::WorkSessionSummary {
            session_id: "session-1".into(),
            workspace_id: "ws".into(),
            conversation_id: "conv".into(),
            plan_id: "plan-1".into(),
            title: "Matter".into(),
            status: "result_ready".into(),
            phase: "reporting".into(),
            read_only: false,
            priority: "normal".into(),
            updated_at: "2026-12-09T00:00:00Z".into(),
            accepted: false,
            result_accepted_at: None,
            matter_id: None,
            accepted_by: None,
            worktree_path: None,
            approval_id: None,
            handoff_status: None,
            anchor_message_ids: Vec::new(),
            follow_up_epoch: Some(0),
        };
        let run = run_fact(&plan, &summary, "delegated", 1);
        assert_eq!(plan, before);
        assert_eq!(
            plan["evidenceRefs"],
            json!([
                format!("/tmp/conversations/c.tool-results/{hash}.json"),
                call,
                report,
            ])
        );
        let refs: Vec<_> = run["evidenceRefs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        assert_eq!(refs, vec![diff, report, file]);

        let digest = "c".repeat(32);
        let long = "d".repeat(64);
        let dropped = [
            call.to_owned(),
            format!("{call}.json"),
            "TOOL-RESULT://CALL-00491945-902C-46D4-AA1F-5B3C6B1E1234".into(),
            "local-file-artifact://handle".into(),
            "local-git-artifact://repo".into(),
            shell.into(),
            "working-plan://plan-1".into(),
            "tool-attempt://call-00491945-902c-46d4-aa1f-5b3c6b1e1234".into(),
            archive,
            archive_win,
            "call-00491945-902c-46d4-aa1f-5b3c6b1e1234".into(),
            digest,
            format!("{long}.txt"),
            format!("{long}.JSON"),
            "  ".into(),
        ];
        assert!(
            dropped
                .iter()
                .all(|reference| !is_human_timeline_evidence_ref(reference))
        );
        let short = "e".repeat(31);
        let longer = "f".repeat(65);
        for reference in [
            report,
            diff,
            file,
            "notes.txt",
            "https://github.com/org/repo/pull/12",
            "local-file://src/app.tsx",
            short.as_str(),
            longer.as_str(),
        ] {
            assert!(is_human_timeline_evidence_ref(reference), "{reference}");
        }
        let mut bare = json!({"state": "running"});
        retain_human_timeline_evidence(&mut bare);
        assert!(bare.get("evidenceRefs").is_none());
    }

    #[test]
    fn run_fact_stamps_ended_at_for_settled_unknown_and_blocked_runs() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("EndedAtBot"))
            .unwrap();
        let scope = entry.workspace_id;
        let parent = profile.agent_conversation_id.unwrap();
        let updated_at = "2026-12-10T08:00:00.000Z";
        let cases = [
            (
                "completed",
                "completed",
                "completed",
                Value::Null,
                "settled",
                true,
            ),
            (
                "paused",
                "awaiting_outcome",
                "blocked",
                json!("unknown"),
                "unknown",
                true,
            ),
            (
                "accepted",
                "blocked",
                "blocked",
                Value::Null,
                "blocked",
                true,
            ),
            (
                "executing",
                "running",
                "running",
                Value::Null,
                "running",
                false,
            ),
        ];
        for (plan_status, phase, runner_status, runtime_outcome, expected_state, expect_ended) in
            cases
        {
            let mut runner = json!({ "status": runner_status });
            if phase == "awaiting_outcome" {
                runner["blockedReason"] = json!("execution_outcome_unknown");
            }
            let plan = json!({
                "planId": "plan-ended",
                "title": "EndedAt check",
                "status": plan_status,
                "createdAt": "2026-12-10T07:00:00.000Z",
                "updatedAt": updated_at,
                "tasks": [],
                "runner": runner,
                "delegationOrigin": {
                    "workspaceId": scope,
                    "sessionId": "sess-1",
                    "parentConversationId": parent,
                    "workerConversationId": "worker-1",
                    "phase": phase,
                    "runtimeOutcome": runtime_outcome,
                    "followUpEpoch": 0,
                }
            });
            let summary = host.supervisor().summarize(&plan);
            let run = run_fact(&plan, &summary, "write", 1);
            assert_eq!(run["state"], expected_state, "{plan_status}/{phase}");
            if expect_ended {
                assert_eq!(
                    run["endedAt"], updated_at,
                    "{plan_status}/{phase} must stamp endedAt"
                );
            } else {
                assert!(
                    run["endedAt"].is_null(),
                    "{plan_status}/{phase} must keep endedAt null"
                );
            }
        }
    }
}

#[cfg(test)]
#[test]
fn adr160_worker_start_only_accepts_the_existing_registered_specification() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("repo");
    crate::supervisor::isolation_tests::init(&repo);
    let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(&repo, Some("Worktree")).unwrap();
    let scope = &entry.workspace_id;
    host.ensure_lease(scope).unwrap();
    let service = MatterService::new(home.path());
    let opened = service
        .create_user(
            scope,
            "create",
            Brief {
                title: "Existing task".into(),
                goal: "Check registered fixture".into(),
                constraints: vec![],
                done_means: DoneMeans::Text("Review result".into()),
            },
        )
        .unwrap();
    let id = matter_id(&opened.receipt).unwrap();
    let mut state = crate::provider::TurnExecutionState {
        workspace_id: scope.clone(),
        workspace_path: repo,
        holds_lease: true,
        conversation_id: id.into(),
        current_input_id: "worker-start-test".into(),
        current_input_anchors: vec!["worker-start-test".into()],
        ..Default::default()
    };
    let mut start = |matter: &str, rev: u64, spec: &str| {
        service.start_existing_worker(
            host.supervisor(),
            &mut state,
            &json!({"operationId":"test-start","matterId":matter,"revision":rev,"specRef":spec}),
            true,
        )
    };
    assert!(start("missing", 1, "spec/v1.md").is_err());
    assert!(matches!(
        start(id, 2, "spec/v1.md"),
        Err(MatterError::Rejected("VERSION_CONFLICT"))
    ));
    assert!(start(id, 1, "../spec.md").is_err());
    assert!(host.supervisor().list_workspace_plans(scope).is_empty());
    let body = "Only the revised specification is authoritative.";
    let revised = service
        .revise_spec(
            scope,
            id,
            "edit",
            &json!({"spec_body":body,"expected_revision":1}),
            true,
        )
        .unwrap();
    assert_eq!(revised["specRef"], "spec/v2.md");
    assert!(start(id, 2, "spec/v1.md").is_err());
    let root = profile.agent_conversation_id.as_deref().unwrap();
    let l = peer_store::matter::v10::MatterKernelV10::open_live(home.path())
        .unwrap()
        .logical_for_bot(scope, profile.registration_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(host.supervisor().matter_parent(scope, id, id).unwrap(), l);
    let tail =
        crate::supervisor::parent_coordination::fixture_direct_tail(home.path(), scope, root);
    let run = start(id, 2, "spec/v2.md").unwrap();
    let spec = super::spec_files::WorkerSpecification::load(home.path(), scope, id, 2).unwrap();
    assert!(spec.inline_prompt(home.path()).unwrap().ends_with(body));
    assert_eq!(run["matterId"], id);
    assert!(run["run"]["sessionId"].is_string());
    let plan = host
        .supervisor()
        .find_plan_by_session(scope, run["run"]["sessionId"].as_str().unwrap())
        .unwrap();
    let origin = &plan["delegationOrigin"];
    assert!(origin["matterThreadConversationId"].is_null());
    assert_ne!(origin["parentConversationId"], id);
    assert_ne!(origin["parentConversationId"], tail);
    assert_eq!(origin["parentConversationId"], l);
    crate::supervisor::parent_coordination::assert_matter_target(&plan, id);
    assert_eq!(host.supervisor().list_workspace_plans(scope).len(), 1);
    assert!(start(id, 1, "spec/v1.md").is_err());
    assert_eq!(host.supervisor().list_workspace_plans(scope).len(), 1);
    // A never-started reservation can be cancelled without an execution result.
    let cancel =
        json!({"matterId":id,"operationId":"run-only","reason":"owner","scope":"run_only"});
    let result = service
        .cancel_supervised(host.supervisor(), scope, true, &cancel)
        .unwrap();
    assert_eq!(result["stoppedLive"], false);
    assert_eq!(result["cancelledRunId"], run["run"]["sessionId"]);
    assert_eq!(result["worker"]["disposition"], "cancelled");
    assert_eq!(result["worker"]["fenced"], false);
    let replay = service
        .cancel_supervised(host.supervisor(), scope, true, &cancel)
        .unwrap();
    assert_eq!(replay["worker"], result["worker"]);
}
