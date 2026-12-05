//! The typed holders share the Plan ledger's SQLite writer transaction and
//! conflict relation. Legacy Plan rows, receipts and closures retain their IDs.
use super::{ExecutionResourceStore, ResourceError, claims, database, scopes};
use peer_protocol::{ExecutionResourceOwner, ExecutionResourceScope};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

mod worktree;
pub use worktree::{StoppedWorktreeClaim, WorktreeOperationIntent, WorktreeReconciliation};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Active,
    Dispatched,
    RetainedUnknown,
    Released,
}
impl Phase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Dispatched => "dispatched",
            Self::RetainedUnknown => "retained_unknown",
            Self::Released => "released",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedResourceClaim {
    id: String,
    owner: ExecutionResourceOwner,
}
impl OwnedResourceClaim {
    pub fn id(&self) -> &str {
        &self.id
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceBlocker {
    pub kind: String,
    pub code: String,
    pub owner_kind: String,
    pub claim_id: String,
    pub resource_ref: String,
    pub next_action: &'static str,
}
impl ResourceBlocker {
    fn for_legacy(raw: &Value, resource_ref: &str) -> Result<Self, ResourceError> {
        let blocker = claims::blocker(raw);
        let code = super::text(&blocker["code"])?;
        Ok(Self {
            kind: super::text(&blocker["kind"])?.into(),
            code: code.into(),
            owner_kind: "legacy_plan".into(),
            claim_id: super::text(&blocker["claimId"])?.into(),
            resource_ref: resource_ref.into(),
            next_action: if code == "resource_busy" {
                "wait_for_resource"
            } else {
                "reconcile_execution_outcome"
            },
        })
    }
}

#[derive(Debug)]
pub enum ResourceAcquire {
    Acquired(OwnedResourceClaim),
    Blocked(ResourceBlocker),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    id: String,
    owner: ExecutionResourceOwner,
    resources: Vec<scopes::ResourceIdentity>,
    phase: Phase,
    parent: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    live_connection: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree: Option<worktree::WorktreeDispatch>,
    updated_at: String,
}
impl Record {
    fn check(&self) -> Result<(), ResourceError> {
        validate_owner(&self.owner)?;
        super::stamp(&self.updated_at)?;
        if let Some(dispatch) = &self.worktree {
            dispatch.check(&self.owner, self.phase)?;
        }
        if self.resources.is_empty()
            || self.resources.len() > 33
            || uuid::Uuid::parse_str(&self.id).is_err()
            || self
                .parent
                .as_ref()
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
        {
            return Err(ResourceError::Invalid);
        }
        for resource in &self.resources {
            super::text(&Value::from(resource.identity.as_str()))?;
            if scopes::scope_for_ref(&resource.resource_ref).is_none()
                && !resource.resource_ref.starts_with("git-ref:")
            {
                return Err(ResourceError::Invalid);
            }
        }
        Ok(())
    }
    fn save(&self, c: &Connection) -> Result<(), ResourceError> {
        self.check()?;
        let value = serde_json::to_value(self).map_err(|_| ResourceError::Invalid)?;
        c.execute(
            "INSERT OR REPLACE INTO resource_owners VALUES(?,?,?)",
            rusqlite::params![self.id, self.phase.as_str(), super::sql_json(&value)?],
        )?;
        Ok(())
    }
    fn admit(&self) -> Result<(), ResourceError> {
        if !matches!(self.phase, Phase::Active | Phase::Dispatched) {
            return Err(ResourceError::ClaimClosed);
        }
        for expected in &self.resources {
            let actual = if let Some(path) = expected.resource_ref.strip_prefix("directory:") {
                scopes::directory_resource(path, expected.identity == "missing")?
            } else if let Some(path) = expected.resource_ref.strip_prefix("file:") {
                scopes::file_resource(path, true)?
            } else if let Some(path) = expected.resource_ref.strip_prefix("git-common-dir:") {
                scopes::git_common_resource(path)?
            } else {
                // Branch claims are keyed by the common-dir identity above.
                continue;
            };
            // Active admission binds the observed inode before dispatch.
            // A controlled file effect can then materialize or replace that
            // inode. Its Provider verifies the resolved parent and target at
            // the write boundary; the Claim still protects the same path.
            let materializing =
                self.phase == Phase::Dispatched && expected.resource_ref.starts_with("file:");
            if actual.resource_ref != expected.resource_ref
                || (!materializing && actual.identity != expected.identity)
            {
                return Err(ResourceError::ClaimScope);
            }
        }
        Ok(())
    }
}

fn validate_owner(owner: &ExecutionResourceOwner) -> Result<(), ResourceError> {
    let fields: &[&str] = match owner {
        ExecutionResourceOwner::NativeWorker {
            workspace_id,
            execution,
            tool_call_id,
            host_epoch,
        } => {
            if !execution.valid() {
                return Err(ResourceError::Invalid);
            }
            &[
                workspace_id,
                &execution.conversation_id,
                &execution.stream_id,
                tool_call_id.as_deref().unwrap_or("-"),
                host_epoch,
            ]
        }
        ExecutionResourceOwner::DirectTurn {
            workspace_id,
            conversation_id,
            turn_id,
            tool_call_id,
            host_epoch,
        } => &[
            workspace_id,
            conversation_id,
            turn_id,
            tool_call_id,
            host_epoch,
        ],
        ExecutionResourceOwner::WorktreeManagement {
            operation_id,
            checkout,
            repo_common_dir,
            branch,
            host_epoch,
            ..
        } => &[
            operation_id,
            checkout,
            repo_common_dir,
            branch.as_deref().unwrap_or("-"),
            host_epoch,
        ],
    };
    if fields
        .iter()
        .any(|field| field.is_empty() || field.len() > 8192 || field.chars().any(char::is_control))
    {
        return Err(ResourceError::Invalid);
    }
    Ok(())
}

fn scoped_resources(
    owner: Option<&ExecutionResourceOwner>,
    requested: &[ExecutionResourceScope],
) -> Result<Vec<scopes::ResourceIdentity>, ResourceError> {
    if requested.is_empty() || requested.len() > 32 {
        return Err(ResourceError::Scope);
    }
    let mut resources = BTreeMap::new();
    let management = matches!(
        owner,
        Some(ExecutionResourceOwner::WorktreeManagement { .. })
    );
    for scope in requested {
        let resource = match scope {
            ExecutionResourceScope::Directory { path } => {
                scopes::directory_resource(path, management)?
            }
            ExecutionResourceScope::File { path } => scopes::file_resource(path, true)?,
            ExecutionResourceScope::GitCommonDir { path } => scopes::git_common_resource(path)?,
            _ => return Err(ResourceError::Scope),
        };
        resources.insert(resource.resource_ref.clone(), resource);
    }
    if let Some(ExecutionResourceOwner::WorktreeManagement {
        checkout,
        repo_common_dir,
        branch,
        ..
    }) = owner
    {
        let worktree = scopes::directory_resource(checkout, true)?;
        let common = scopes::git_common_resource(repo_common_dir)?;
        if !resources.contains_key(&worktree.resource_ref)
            || !resources.contains_key(&common.resource_ref)
        {
            return Err(ResourceError::Scope);
        }
        if let Some(branch) = branch {
            let ref_key = peer_protocol::javascript_json_digest(&serde_json::json!([
                common.resource_ref,
                branch
            ]))
            .map_err(|_| ResourceError::Invalid)?;
            let resource_ref = format!("git-ref:{ref_key}");
            resources.insert(
                resource_ref.clone(),
                scopes::ResourceIdentity {
                    resource_ref,
                    identity: common.identity,
                },
            );
        }
    }
    Ok(resources.into_values().collect())
}

fn records(c: &Connection, id: Option<&str>) -> Result<Vec<Record>, ResourceError> {
    if c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?
        < database::OWNED_SCHEMA_VERSION
    {
        return Ok(Vec::new());
    }
    let found = match id {
        Some(id) => database::values(
            c,
            "SELECT json_array(id,state,json(value)) FROM resource_owners WHERE id=?",
            [id],
        ),
        None => database::values(
            c,
            "SELECT json_array(id,state,json(value)) FROM resource_owners WHERE state!='released' OR json_extract(value,'$.phase') IS NOT 'released'",
            [],
        ),
    }?;
    found
        .into_iter()
        .map(|row| {
            let record: Record =
                serde_json::from_value(row[2].clone()).map_err(|_| ResourceError::Invalid)?;
            record.check()?;
            if row[0].as_str() != Some(&record.id) || row[1].as_str() != Some(record.phase.as_str())
            {
                return Err(ResourceError::Invalid);
            }
            Ok(record)
        })
        .collect()
}

fn owned(c: &Connection, claim: &OwnedResourceClaim) -> Result<Record, ResourceError> {
    records(c, Some(&claim.id))?
        .pop()
        .filter(|record| record.owner == claim.owner)
        .ok_or(ResourceError::ClaimMissing)
}

fn execution_owner(owner: &ExecutionResourceOwner) -> Option<ExecutionResourceOwner> {
    let mut execution = owner.clone();
    match &mut execution {
        ExecutionResourceOwner::NativeWorker { tool_call_id, .. } => {
            tool_call_id.take()?;
        }
        ExecutionResourceOwner::DirectTurn { tool_call_id, .. } => tool_call_id.clear(),
        ExecutionResourceOwner::WorktreeManagement { .. } => return None,
    }
    Some(execution)
}

fn connection_claims<'a>(
    c: &Connection,
    owner: &ExecutionResourceOwner,
    companions: &'a [OwnedResourceClaim],
) -> Result<Vec<&'a str>, ResourceError> {
    let execution = execution_owner(owner);
    companions
        .iter()
        .map(|claim| {
            let record = owned(c, claim)?;
            if record.phase != Phase::Dispatched
                || !record.live_connection
                || execution.is_none()
                || execution_owner(&record.owner) != execution
            {
                return Err(ResourceError::ClaimScope);
            }
            record.admit()?;
            Ok(claim.id())
        })
        .collect()
}

fn conflicts(a: &scopes::ResourceIdentity, b: &scopes::ResourceIdentity) -> bool {
    scopes::resource_conflicts(&a.resource_ref, &b.resource_ref)
        || (cfg!(unix)
            && a.identity != "missing"
            && a.identity != "0:0"
            && a.identity == b.identity
            && !a.resource_ref.starts_with("git-ref:")
            && !b.resource_ref.starts_with("git-ref:"))
}

pub(super) fn find_owned_conflict(
    c: &Connection,
    resources: &[scopes::ResourceIdentity],
    ignored_claims: &[&str],
) -> Result<Option<ResourceBlocker>, ResourceError> {
    for record in records(c, None)? {
        if ignored_claims.contains(&record.id.as_str()) {
            continue;
        }
        if let Some(resource) = resources.iter().find(|requested| {
            record
                .resources
                .iter()
                .any(|held| conflicts(held, requested))
        }) {
            let unknown = record.phase == Phase::RetainedUnknown;
            return Ok(Some(ResourceBlocker {
                kind: if unknown { "protection" } else { "owner" }.into(),
                code: if unknown {
                    "execution_outcome_unknown"
                } else {
                    "resource_busy"
                }
                .into(),
                owner_kind: match record.owner {
                    ExecutionResourceOwner::NativeWorker { .. } => "native_worker",
                    ExecutionResourceOwner::DirectTurn { .. } => "direct_turn",
                    ExecutionResourceOwner::WorktreeManagement { .. } => "worktree_management",
                }
                .into(),
                claim_id: record.id,
                resource_ref: resource.resource_ref.clone(),
                next_action: if unknown {
                    "reconcile_execution_outcome"
                } else {
                    "wait_for_resource"
                },
            }));
        }
    }
    Ok(None)
}

fn find_conflict(
    c: &Connection,
    resources: &[scopes::ResourceIdentity],
    ignored_claims: &[&str],
) -> Result<Option<ResourceBlocker>, ResourceError> {
    if let Some(blocker) = find_owned_conflict(c, resources, ignored_claims)? {
        return Ok(Some(blocker));
    }
    for raw in claims::claims(c, None)? {
        let held = scopes::ResourceIdentity {
            resource_ref: super::text(&raw["resourceRef"])?.into(),
            identity: super::text(&raw["identity"])?.into(),
        };
        if let Some(resource) = resources
            .iter()
            .find(|requested| conflicts(&held, requested))
        {
            return Ok(Some(ResourceBlocker::for_legacy(
                &raw,
                &resource.resource_ref,
            )?));
        }
    }
    Ok(None)
}

impl ExecutionResourceStore {
    pub fn inspect_owned_resources(
        &self,
        requested: &[ExecutionResourceScope],
    ) -> Result<Option<ResourceBlocker>, ResourceError> {
        let resources = scoped_resources(None, requested)?;
        self.read(|c| find_conflict(c, &resources, &[]))
    }

    /// A nested tool reservation may use its Worker checkout claim. It still
    /// competes for every additional resource, and has its own completion state.
    pub fn acquire_owned(
        &mut self,
        owner: ExecutionResourceOwner,
        requested: &[ExecutionResourceScope],
        parent: Option<&OwnedResourceClaim>,
        at: &str,
    ) -> Result<ResourceAcquire, ResourceError> {
        self.acquire_owned_with_connections(owner, requested, parent, &[], at)
    }

    /// Reuses settled, live connection protection within the same execution.
    pub fn acquire_owned_with_connections(
        &mut self,
        owner: ExecutionResourceOwner,
        requested: &[ExecutionResourceScope],
        parent: Option<&OwnedResourceClaim>,
        companions: &[OwnedResourceClaim],
        at: &str,
    ) -> Result<ResourceAcquire, ResourceError> {
        validate_owner(&owner)?;
        super::stamp(at)?;
        self.transaction(|c| {
            let resources = scoped_resources(Some(&owner), requested)?;
            if let Some(parent) = parent {
                let parent = owned(c, parent)?;
                let mut base_owner = owner.clone();
                if let ExecutionResourceOwner::NativeWorker { tool_call_id, .. } = &mut base_owner {
                    if tool_call_id.take().is_none() { return Err(ResourceError::ClaimScope); }
                } else { return Err(ResourceError::ClaimScope); }
                if parent.parent.is_some() || parent.owner != base_owner {
                    return Err(ResourceError::ClaimScope);
                }
                parent.admit()?;
            }
            let mut allowed = connection_claims(c, &owner, companions)?;
            allowed.extend(parent.iter().map(|parent| parent.id()));
            if let Some(blocker) = find_conflict(c, &resources, &allowed)? {
                return Ok(ResourceAcquire::Blocked(blocker));
            }
            if c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < database::OWNED_SCHEMA_VERSION {
                c.execute_batch("CREATE TABLE resource_owners (id TEXT NOT NULL PRIMARY KEY,state TEXT NOT NULL,value TEXT NOT NULL)")?;
                c.pragma_update(None, "user_version", database::OWNED_SCHEMA_VERSION)?;
            }
            let id = uuid::Uuid::new_v4().to_string();
            Record { id: id.clone(), owner: owner.clone(), resources, phase: Phase::Active, parent: parent.map(|claim| claim.id.clone()), live_connection: false, worktree: None, updated_at: at.into() }.save(c)?;
            Ok(ResourceAcquire::Acquired(OwnedResourceClaim { id, owner }))
        })
    }

    /// Atomically adds scopes to the same owned dispatch. Hooks and the
    /// Provider for one call share its lifetime without excluding themselves.
    pub fn extend_owned(
        &mut self,
        claim: &OwnedResourceClaim,
        requested: &[ExecutionResourceScope],
        companions: &[OwnedResourceClaim],
        at: &str,
    ) -> Result<Option<ResourceBlocker>, ResourceError> {
        super::stamp(at)?;
        self.transaction(|c| {
            let mut record = owned(c, claim)?;
            if !matches!(record.phase, Phase::Active | Phase::Dispatched) {
                return Err(ResourceError::ClaimClosed);
            }
            let resources = scoped_resources(Some(&record.owner), requested)?;
            let mut allowed = connection_claims(c, &record.owner, companions)?;
            allowed.push(claim.id());
            if let Some(parent_id) = &record.parent {
                let parent = records(c, Some(parent_id))?
                    .pop()
                    .ok_or(ResourceError::ClaimMissing)?;
                parent.admit()?;
                allowed.push(parent_id);
            }
            if let Some(blocker) = find_conflict(c, &resources, &allowed)? {
                return Ok(Some(blocker));
            }
            for resource in resources {
                if !record
                    .resources
                    .iter()
                    .any(|held| held.resource_ref == resource.resource_ref)
                {
                    record.resources.push(resource);
                }
            }
            record.updated_at = at.into();
            record.save(c)?;
            Ok(None)
        })
    }

    /// An external file proposal can reuse only this Worker's live checkout
    /// reservation. A file claim, direct turn, or another epoch cannot stand in.
    pub fn admit_worker_checkout(
        &self,
        claim: &OwnedResourceClaim,
        root: &std::path::Path,
        attempt: &str,
        lease: &str,
    ) -> Result<(), ResourceError> {
        self.read(|db| {
            let record=owned(db,claim)?;
            if !matches!(&record.owner,ExecutionResourceOwner::NativeWorker { execution,tool_call_id:None,host_epoch,.. }
                if execution.stream_id==attempt && host_epoch==lease) {return Err(ResourceError::ClaimScope);}
            let current=scopes::directory_resource(root,false)?;
            if !record.resources.iter().any(|r|r.resource_ref==current.resource_ref && r.identity==current.identity) {
                return Err(ResourceError::ClaimScope);
            }
            record.admit()
        })
    }

    pub fn admit_owned(&self, claim: &OwnedResourceClaim) -> Result<(), ResourceError> {
        self.read(|c| owned(c, claim)?.admit())
    }

    /// This transition is durable before any external effect may start.
    pub fn dispatch_owned(
        &mut self,
        claim: &OwnedResourceClaim,
        at: &str,
    ) -> Result<(), ResourceError> {
        self.transition_owned(claim, Phase::Active, Phase::Dispatched, at)
    }

    /// The call's result is durably settled and its MCP connection still lives.
    /// Keep the reservation until the owning host stops that connection.
    pub fn keep_live_connection(
        &mut self,
        claim: &OwnedResourceClaim,
        at: &str,
    ) -> Result<(), ResourceError> {
        super::stamp(at)?;
        self.transaction(|c| {
            let mut record = owned(c, claim)?;
            if record.phase != Phase::Dispatched || execution_owner(&record.owner).is_none() {
                return Err(ResourceError::ClaimScope);
            }
            let resources = &record.resources;
            // Only an opaque checkout claim may follow a pooled connection.
            if resources
                .iter()
                .any(|resource| resource.resource_ref.starts_with("file:"))
            {
                return Err(ResourceError::ClaimScope);
            }
            record.live_connection = true;
            record.updated_at = at.into();
            record.save(c)
        })
    }

    pub fn retain_owned_unknown(
        &mut self,
        claim: &OwnedResourceClaim,
        at: &str,
    ) -> Result<(), ResourceError> {
        super::stamp(at)?;
        self.transaction(|c| {
            let mut record = owned(c, claim)?;
            if record.phase == Phase::Released {
                return Err(ResourceError::ReceiptStale);
            }
            record.phase = Phase::RetainedUnknown;
            record.updated_at = at.into();
            record.save(c)
        })
    }

    /// For unstarted reservations, or after the caller has durably settled the
    /// owned effect and confirmed every associated process has stopped.
    pub fn finish_owned(
        &mut self,
        claim: &OwnedResourceClaim,
        at: &str,
    ) -> Result<(), ResourceError> {
        super::stamp(at)?;
        self.transaction(|c| {
            let mut record = owned(c, claim)?;
            match record.phase {
                Phase::RetainedUnknown => return Err(ResourceError::StopUnconfirmed),
                Phase::Released => return Err(ResourceError::ReceiptStale),
                _ => (),
            }
            if records(c, None)?.iter().any(|child| {
                child.parent.as_ref() == Some(&record.id) && child.phase != Phase::RetainedUnknown
            }) {
                return Err(ResourceError::StopUnconfirmed);
            }
            record.phase = Phase::Released;
            record.updated_at = at.into();
            record.save(c)
        })
    }

    /// Reconcile only an execution that has a canonical, stopped journal.
    /// A call still in the journal remains protected, even when its process
    /// has exited. No resource release is inferred from a bare process exit.
    pub fn reconcile_conversation_claims(
        &mut self,
        home: &std::path::Path,
        conversation_id: &str,
        at: &str,
    ) -> Result<(), ResourceError> {
        super::stamp(at)?;
        let run = crate::ConversationStore::new(home)
            .read_conversation_execution(conversation_id)
            .map_err(|_| ResourceError::ReconciliationInvalid)?
            .ok_or(ResourceError::ReconciliationInvalid)?;
        if run.stop.is_none() || !run.handles.is_empty() {
            return Err(ResourceError::StopUnconfirmed);
        }
        let matching = |record: &Record| -> Option<Option<String>> {
            match &record.owner {
                ExecutionResourceOwner::NativeWorker {
                    execution,
                    tool_call_id,
                    host_epoch,
                    ..
                } if *execution == run.identity && host_epoch == &run.owner.host_id => {
                    Some(tool_call_id.clone())
                }
                ExecutionResourceOwner::DirectTurn {
                    conversation_id,
                    turn_id,
                    tool_call_id,
                    host_epoch,
                    workspace_id,
                } if conversation_id == &run.identity.conversation_id
                    && turn_id == &run.identity.stream_id
                    && host_epoch == &run.owner.host_id
                    && run.attribution["workspaceId"] == workspace_id.as_str() =>
                {
                    Some(Some(tool_call_id.clone()))
                }
                _ => None,
            }
        };
        self.transaction(|c| {
            let records = records(c, None)?;
            for mut record in records {
                let Some(call) = matching(&record) else {
                    continue;
                };
                let proven = match call {
                    // The Worker checkout is an admission reservation. Each
                    // dispatched effect has an independent blocking record.
                    None => true,
                    Some(ref call)
                        if run
                            .pending_tools
                            .iter()
                            .any(|pending| &pending.tool_call_id == call) =>
                    {
                        false
                    }
                    Some(_) if record.phase == Phase::Active => true,
                    Some(ref call) => crate::ToolProvenance::new(home)
                        .list_for_conversation(&run.identity.conversation_id, None)
                        .map_err(|_| ResourceError::ReconciliationInvalid)?
                        .iter()
                        .any(|row| {
                            row["conversationId"] == run.identity.conversation_id
                                && row["streamId"] == run.identity.stream_id
                                && row["toolCallId"] == call.as_str()
                                && row["evidenceRef"] == format!("tool-result://{call}")
                        }),
                };
                record.phase = if proven {
                    Phase::Released
                } else {
                    Phase::RetainedUnknown
                };
                record.updated_at = at.into();
                record.save(c)?;
            }
            Ok(())
        })
    }

    fn transition_owned(
        &mut self,
        claim: &OwnedResourceClaim,
        from: Phase,
        to: Phase,
        at: &str,
    ) -> Result<(), ResourceError> {
        super::stamp(at)?;
        self.transaction(|c| {
            let mut record = owned(c, claim)?;
            if record.phase != from {
                return Err(ResourceError::ReceiptStale);
            }
            if to == Phase::Dispatched {
                record.admit()?;
            }
            record.phase = to;
            record.updated_at = at.into();
            record.save(c)
        })
    }
}
