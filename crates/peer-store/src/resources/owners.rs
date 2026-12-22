//! The typed holders share the Plan ledger's SQLite writer transaction and
//! conflict relation. Legacy Plan rows, receipts and closures retain their IDs.
use super::{ExecutionResourceStore, ResourceError, claims, database, scopes};
use peer_protocol::{ExecutionResourceOwner, ExecutionResourceScope};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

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
    /// Workspace of the holder that is still running.
    pub workspace_id: String,
    /// Conversation, turn, tool call, or worktree operation that holds the scope.
    pub holder_id: String,
    pub state: String,
    /// Directory or file path inside `resource_ref`.
    pub path: String,
    /// Human description of the live holder. Dead holders are reaped before this exists.
    pub message: String,
}
impl ResourceBlocker {
    fn for_legacy(raw: &Value, resource_ref: &str) -> Result<Self, ResourceError> {
        let blocker = claims::blocker(raw);
        let code = super::text(&blocker["code"])?;
        let state = raw["state"].as_str().unwrap_or("").to_owned();
        let workspace_id = raw["workspaceId"].as_str().unwrap_or("").to_owned();
        let holder_id = raw["execution"]["sessionId"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        let path = path_of(resource_ref);
        let message = live_holder_message("legacy_plan", &workspace_id, &holder_id, &state, &path);
        Ok(Self {
            kind: super::text(&blocker["kind"])?.into(),
            code: code.into(),
            owner_kind: "legacy_plan".into(),
            claim_id: super::text(&blocker["claimId"])?.into(),
            resource_ref: resource_ref.into(),
            next_action: "wait_for_resource",
            workspace_id,
            holder_id,
            state,
            path,
            message,
        })
    }
}

fn path_of(resource_ref: &str) -> String {
    resource_ref
        .split_once(':')
        .map(|(_, path)| path.to_owned())
        .unwrap_or_else(|| resource_ref.to_owned())
}

fn owner_kind_name(owner: &ExecutionResourceOwner) -> &'static str {
    match owner {
        ExecutionResourceOwner::NativeWorker { .. } => "native_worker",
        ExecutionResourceOwner::DirectTurn { .. } => "direct_turn",
        ExecutionResourceOwner::WorktreeManagement { .. } => "worktree_management",
    }
}

fn holder_of(owner: &ExecutionResourceOwner) -> (String, String) {
    match owner {
        ExecutionResourceOwner::NativeWorker {
            workspace_id,
            execution,
            tool_call_id,
            ..
        } => (
            workspace_id.clone(),
            tool_call_id.clone().unwrap_or_else(|| {
                format!("{}:{}", execution.conversation_id, execution.stream_id)
            }),
        ),
        ExecutionResourceOwner::DirectTurn {
            workspace_id,
            conversation_id,
            turn_id,
            tool_call_id,
            ..
        } => (
            workspace_id.clone(),
            format!("{conversation_id}/{turn_id}/{tool_call_id}"),
        ),
        ExecutionResourceOwner::WorktreeManagement {
            operation_id,
            checkout,
            ..
        } => (String::new(), format!("{operation_id}@{checkout}")),
    }
}

fn live_holder_message(
    owner_kind: &str,
    workspace_id: &str,
    holder_id: &str,
    state: &str,
    path: &str,
) -> String {
    if workspace_id.is_empty() {
        format!(
            "目录 {path} 正被仍在运行的 {owner_kind} 占用（标识 {holder_id}，状态 {state}）。等这次执行结束后再写入或删除。"
        )
    } else {
        format!(
            "目录 {path} 正被仍在运行的 {owner_kind} 占用（工作区 {workspace_id}，标识 {holder_id}，状态 {state}）。等这次执行结束后再写入或删除。"
        )
    }
}

fn blocker_for_record(record: &Record, resource_ref: &str) -> ResourceBlocker {
    let unknown = record.phase == Phase::RetainedUnknown;
    let (workspace_id, holder_id) = holder_of(&record.owner);
    let state = record.phase.as_str().to_owned();
    let path = path_of(resource_ref);
    let owner_kind = owner_kind_name(&record.owner);
    let message = live_holder_message(owner_kind, &workspace_id, &holder_id, &state, &path);
    ResourceBlocker {
        kind: if unknown { "protection" } else { "owner" }.into(),
        code: if unknown {
            "execution_outcome_unknown"
        } else {
            "resource_busy"
        }
        .into(),
        owner_kind: owner_kind.into(),
        claim_id: record.id.clone(),
        resource_ref: resource_ref.into(),
        next_action: "wait_for_resource",
        workspace_id,
        holder_id,
        state,
        path,
        message,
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
    /// Audit kept after an automatic release. Absent on live and historically released rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release: Option<ReleaseAudit>,
    updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseAudit {
    reason: String,
    at: String,
    previous_phase: String,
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
        if let Some(release) = &self.release {
            super::stamp(&release.at)?;
            if !matches!(
                release.reason.as_str(),
                "host_restarted_auto_reaped" | "stale_owner_auto_reaped" | "owner_dead_auto_reaped"
            ) || !matches!(
                release.previous_phase.as_str(),
                "active" | "dispatched" | "retained_unknown"
            ) {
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
            return Ok(Some(blocker_for_record(&record, &resource.resource_ref)));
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
    /// A reserved or retained Worker checkout is execution evidence even if
    /// the runtime session has not yet been written back to its supervisor.
    pub fn has_worker_checkout(
        &self,
        workspace_id: &str,
        conversation_id: &str,
    ) -> Result<bool, ResourceError> {
        self.read(|db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM resource_owners
                WHERE state!='released' AND json_extract(value,'$.owner.kind')='native_worker'
                  AND json_extract(value,'$.owner.workspaceId')=?1
                  AND json_extract(value,'$.owner.execution.conversationId')=?2)",
                rusqlite::params![workspace_id, conversation_id],
                |row| row.get(0),
            )?)
        })
    }

    pub fn inspect_owned_resources(
        &self,
        requested: &[ExecutionResourceScope],
    ) -> Result<Option<ResourceBlocker>, ResourceError> {
        let resources = scoped_resources(None, requested)?;
        self.read(|c| find_conflict(c, &resources, &[]))
    }

    /// A removed checkout can still have a retained claim on its path or contents.
    // The owner preview is read-only. Mirror the existing, scoped reaper
    // used by reserve so an already abandoned claim cannot block admission
    // to the very operation that would reconcile it.
    pub fn inspect_owner_cleanup(
        &self,
        checkout: &Path,
        target: &Path,
        common: &Path,
    ) -> Result<Option<ResourceBlocker>, ResourceError> {
        let resources = [
            scopes::directory_resource(checkout, true)?,
            scopes::directory_resource(target, false)?,
            scopes::git_common_resource(common.to_str().ok_or(ResourceError::Scope)?)?,
        ];
        self.read(|c| {
            let abandoned = records(c, None)?
                .into_iter()
                .filter(|r| owned_reap_reason(r, &OwnerReapMode::Abandoned, "").is_some())
                .map(|r| r.id)
                .collect::<Vec<_>>();
            let ignored = abandoned.iter().map(String::as_str).collect::<Vec<_>>();
            if let Some(b) = find_owned_conflict(c, &resources, &ignored)? {
                return Ok(Some(b));
            }
            for raw in claims::claims(c, None)? {
                if super::reaper::reclaimable_on_reserve(&raw) {
                    continue;
                }
                let held = scopes::ResourceIdentity {
                    resource_ref: super::text(&raw["resourceRef"])?.into(),
                    identity: super::text(&raw["identity"])?.into(),
                };
                if let Some(resource) = resources.iter().find(|r| conflicts(&held, r)) {
                    return Ok(Some(ResourceBlocker::for_legacy(
                        &raw,
                        &resource.resource_ref,
                    )?));
                }
            }
            Ok(None)
        })
    }

    pub fn inspect_worktree_cleanup(
        &self,
        checkout: &Path,
        target: &Path,
        common: &Path,
    ) -> Result<Option<ResourceBlocker>, ResourceError> {
        let resources = [
            scopes::directory_resource(checkout, true)?,
            scopes::directory_resource(target, false)?,
            scopes::git_common_resource(common.to_str().ok_or(ResourceError::Scope)?)?,
        ];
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
            super::reaper::reap_abandoned(
                c,
                at,
                Some(&super::reaper::AbandonedRequest {
                    resources: &resources,
                    relaxed_primary: None,
                    keep_execution: None,
                }),
            )?;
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
            Record { id: id.clone(), owner: owner.clone(), resources, phase: Phase::Active, parent: parent.map(|claim| claim.id.clone()), live_connection: false, worktree: None, release: None, updated_at: at.into() }.save(c)?;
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
            super::reaper::reap_abandoned(
                c,
                at,
                Some(&super::reaper::AbandonedRequest {
                    resources: &resources,
                    relaxed_primary: None,
                    keep_execution: None,
                }),
            )?;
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

pub(super) enum OwnerReapMode {
    /// Process start: every non-released owner is dead unless the caller keeps it.
    Boot,
    /// A later acquire: release only holders that already left the live phases
    /// and are not an in-process worktree reconciliation fence.
    Abandoned,
}

pub(super) struct OwnedReap {
    pub claim_id: String,
    pub resource_ref: String,
    pub reason: &'static str,
    pub owner_kind: &'static str,
    pub previous_state: String,
}

fn owner_epoch(owner: &ExecutionResourceOwner) -> &str {
    match owner {
        ExecutionResourceOwner::NativeWorker { host_epoch, .. }
        | ExecutionResourceOwner::DirectTurn { host_epoch, .. }
        | ExecutionResourceOwner::WorktreeManagement { host_epoch, .. } => host_epoch,
    }
}

fn owned_reap_reason(
    record: &Record,
    mode: &OwnerReapMode,
    current_epoch: &str,
) -> Option<&'static str> {
    if matches!(record.phase, Phase::Released) {
        return None;
    }
    match mode {
        OwnerReapMode::Boot => {
            let epoch = owner_epoch(&record.owner);
            Some(if !epoch.is_empty() && epoch != current_epoch {
                "host_restarted_auto_reaped"
            } else {
                "stale_owner_auto_reaped"
            })
        }
        OwnerReapMode::Abandoned => {
            // Active and Dispatched rows are the in-process fence. A stopped
            // worktree stays fenced until its adapter reconciles it or the
            // process restarts and the boot reaper runs.
            if record.phase != Phase::RetainedUnknown || record.worktree.is_some() {
                return None;
            }
            Some("owner_dead_auto_reaped")
        }
    }
}

pub(super) fn reap_owned(
    c: &Connection,
    mode: OwnerReapMode,
    current_epoch: &str,
    now: &str,
    request: Option<&super::reaper::AbandonedRequest<'_>>,
) -> Result<Vec<OwnedReap>, ResourceError> {
    let mut released = Vec::new();
    for mut record in records(c, None)? {
        let Some(reason) = owned_reap_reason(&record, &mode, current_epoch) else {
            continue;
        };
        if let Some(request) = request
            && !request.resources.iter().any(|requested| {
                record
                    .resources
                    .iter()
                    .any(|held| conflicts(held, requested))
            })
        {
            continue;
        }
        let previous_state = record.phase.as_str().to_owned();
        let resource_ref = record
            .resources
            .first()
            .map(|resource| resource.resource_ref.clone())
            .unwrap_or_default();
        record.release = Some(ReleaseAudit {
            reason: reason.to_owned(),
            at: now.to_owned(),
            previous_phase: previous_state.clone(),
        });
        record.phase = Phase::Released;
        record.updated_at = now.to_owned();
        record.save(c)?;
        released.push(OwnedReap {
            claim_id: record.id,
            resource_ref,
            reason,
            owner_kind: owner_kind_name(&record.owner),
            previous_state,
        });
    }
    Ok(released)
}

pub(super) fn release_audit(c: &Connection, id: &str) -> Result<Option<Value>, ResourceError> {
    let Some(record) = records(c, Some(id))?.pop() else {
        return Ok(None);
    };
    let Some(release) = record.release else {
        return Ok(None);
    };
    let resource_ref = record
        .resources
        .first()
        .map(|resource| resource.resource_ref.clone())
        .unwrap_or_default();
    Ok(Some(serde_json::json!({
        "claimId": record.id,
        "state": record.phase.as_str(),
        "releaseReason": release.reason,
        "previousPhase": release.previous_phase,
        "resourceRef": resource_ref,
        "ownerKind": owner_kind_name(&record.owner),
        "at": release.at,
    })))
}

pub(super) struct OwnerSnapshot {
    pub claim_id: String,
    pub owner_kind: &'static str,
    pub state: String,
    pub workspace_id: String,
    pub holder_id: String,
    pub resource_ref: String,
    pub live: bool,
    pub release_reason: Option<String>,
}

pub(super) fn owner_snapshot(
    connection: &Connection,
    id: &str,
) -> Result<Option<OwnerSnapshot>, ResourceError> {
    let Some(record) = records(connection, Some(id))?.pop() else {
        return Ok(None);
    };
    let (workspace_id, holder_id) = holder_of(&record.owner);
    let resource_ref = record
        .resources
        .first()
        .map(|resource| resource.resource_ref.clone())
        .unwrap_or_default();
    let live = matches!(record.phase, Phase::Active | Phase::Dispatched)
        || (record.phase == Phase::RetainedUnknown && record.worktree.is_some());
    Ok(Some(OwnerSnapshot {
        claim_id: record.id,
        owner_kind: owner_kind_name(&record.owner),
        state: record.phase.as_str().to_owned(),
        workspace_id,
        holder_id,
        resource_ref,
        live,
        release_reason: record.release.map(|release| release.reason),
    }))
}
