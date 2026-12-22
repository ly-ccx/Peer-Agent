//! Automatic release of resource claims whose holder is already dead.
//!
//! A claim exists to keep two live writers off the same directory. A holder
//! from a previous process, a finished turn, or a recorder that is not alive
//! is not a writer. Reaping keeps the row and writes a close receipt.
use super::{
    ExecutionResourceStore, ResourceError,
    claims::{self, open_handles},
    database::{self, put_claim},
    ids, next_revision, owners, stamp, text,
};
use peer_protocol::javascript_json_digest;
use rusqlite::Connection;
use serde_json::{Value, json};

pub const HOST_RESTARTED: &str = "host_restarted_auto_reaped";
pub const STALE_OWNER: &str = "stale_owner_auto_reaped";
pub const OWNER_DEAD: &str = "owner_dead_auto_reaped";

/// OS process identity copied off a claim. The callback must not store the borrows.
#[derive(Debug, Clone, Copy)]
pub struct RecordedProcess<'a> {
    pub pid: u32,
    pub pid_start: &'a str,
    pub boot_id: &'a str,
    pub host_id: &'a str,
}

/// Facts for one boot-time sweep. `recorder_alive` returns whether that pid is
/// still the same process. A recorder the host cannot prove alive is dead.
pub struct StaleClaimQuery<'a> {
    pub current_host_epoch: &'a str,
    pub now: &'a str,
    pub recorder_alive: &'a dyn Fn(&RecordedProcess<'_>) -> bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReapedClaim {
    pub claim_id: String,
    pub resource_ref: String,
    pub reason: String,
    pub owner_kind: String,
    pub previous_state: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReapReport {
    pub released: Vec<ReapedClaim>,
}

/// Read-only view of one owned claim, including a released row kept for audit.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerStatus {
    pub claim_id: String,
    pub owner_kind: String,
    pub state: String,
    pub workspace_id: String,
    pub holder_id: String,
    pub resource_ref: String,
    pub path: String,
    pub live: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_reason: Option<String>,
}

enum Mode<'a> {
    Boot {
        current_epoch: &'a str,
        recorder_alive: &'a dyn Fn(&RecordedProcess<'_>) -> bool,
    },
    Abandoned,
}

impl ExecutionResourceStore {
    /// Release every non-live claim left by a previous process.
    ///
    /// Call this once when the current host epoch is created, before any new
    /// execution in this process acquires a directory. Rows stay in the ledger
    /// with `releaseReason` set to the close receipt.
    pub fn reap_stale_claims(
        &mut self,
        query: &StaleClaimQuery<'_>,
    ) -> Result<ReapReport, ResourceError> {
        stamp(query.now)?;
        if query.current_host_epoch.is_empty() || query.current_host_epoch.len() > 8192 {
            return Err(ResourceError::Invalid);
        }
        self.transaction(|connection| {
            reap_connection(
                connection,
                Mode::Boot {
                    current_epoch: query.current_host_epoch,
                    recorder_alive: query.recorder_alive,
                },
                query.now,
                None,
            )
        })
    }

    /// Release holders that have already left the live phases and have no live handle.
    ///
    /// Active and dispatched owners, and a stopped worktree waiting for its own
    /// reconciliation, stay. The next conflicting acquire calls this first.
    pub fn reap_abandoned_claims(&mut self, now: &str) -> Result<ReapReport, ResourceError> {
        stamp(now)?;
        self.transaction(|connection| reap_connection(connection, Mode::Abandoned, now, None))
    }

    /// Whether an owned claim is a live writer or an audited release.
    pub fn owner_status(&self, id: &str) -> Result<Option<OwnerStatus>, ResourceError> {
        self.read(|connection| {
            let Some(row) = owners::owner_snapshot(connection, id)? else {
                return Ok(None);
            };
            let path = row
                .resource_ref
                .split_once(':')
                .map(|(_, path)| path.to_owned())
                .unwrap_or_else(|| row.resource_ref.clone());
            Ok(Some(OwnerStatus {
                claim_id: row.claim_id,
                owner_kind: row.owner_kind.to_owned(),
                state: row.state,
                workspace_id: row.workspace_id,
                holder_id: row.holder_id,
                resource_ref: row.resource_ref,
                path,
                live: row.live,
                release_reason: row.release_reason,
            }))
        })
    }

    /// Close receipt for one claim id, legacy or owned. Missing when the row
    /// was released by an older path that did not record a reason.
    pub fn stored_release(&self, id: &str) -> Result<Option<Value>, ResourceError> {
        self.read(|connection| {
            if let Some(claim) = claims::claims(connection, Some(id))?.pop()
                && claim["state"] == "released"
                && claim.get("releaseReason").is_some()
            {
                return Ok(Some(json!({
                    "claimId": claim["claimId"],
                    "state": "released",
                    "releaseReason": claim["releaseReason"],
                    "releaseProof": claim["releaseProof"],
                    "resourceRef": claim["resourceRef"],
                    "ownerKind": "legacy_plan",
                })));
            }
            owners::release_audit(connection, id)
        })
    }
}

/// Resources a caller is about to take. Only abandoned claims that would block
/// those resources are released. `None` reaps every abandoned claim.
pub(super) struct AbandonedRequest<'a> {
    pub resources: &'a [super::scopes::ResourceIdentity],
    /// Plan directory that may be reserved while a nested file stays reconciling.
    pub relaxed_primary: Option<&'a str>,
    /// Legacy execution that still owns its own fence.
    pub keep_execution: Option<&'a peer_protocol::SessionExecutionIdentity>,
}

pub(super) fn reap_abandoned(
    connection: &Connection,
    now: &str,
    request: Option<&AbandonedRequest<'_>>,
) -> Result<(), ResourceError> {
    reap_connection(connection, Mode::Abandoned, now, request).map(|_| ())
}

fn reap_connection(
    connection: &Connection,
    mode: Mode<'_>,
    now: &str,
    request: Option<&AbandonedRequest<'_>>,
) -> Result<ReapReport, ResourceError> {
    let mut released = Vec::new();
    let (owner_mode, current_epoch) = match &mode {
        Mode::Boot { current_epoch, .. } => (owners::OwnerReapMode::Boot, *current_epoch),
        Mode::Abandoned => (owners::OwnerReapMode::Abandoned, ""),
    };
    for row in owners::reap_owned(connection, owner_mode, current_epoch, now, request)? {
        released.push(ReapedClaim {
            claim_id: row.claim_id,
            resource_ref: row.resource_ref,
            reason: row.reason.to_owned(),
            owner_kind: row.owner_kind.to_owned(),
            previous_state: row.previous_state,
        });
    }
    released.extend(reap_legacy(connection, &mode, now, request)?);
    Ok(ReapReport { released })
}

fn reap_legacy(
    connection: &Connection,
    mode: &Mode<'_>,
    now: &str,
    request: Option<&AbandonedRequest<'_>>,
) -> Result<Vec<ReapedClaim>, ResourceError> {
    let mut released = Vec::new();
    for claim in claims::claims(connection, None)? {
        let Some(reason) = legacy_reason(&claim, mode) else {
            continue;
        };
        if !legacy_blocks_request(&claim, request) {
            continue;
        }
        released.push(release_legacy(connection, claim, reason, now)?);
    }
    Ok(released)
}

fn legacy_blocks_request(claim: &Value, request: Option<&AbandonedRequest<'_>>) -> bool {
    let Some(request) = request else {
        return true;
    };
    if request
        .keep_execution
        .is_some_and(|execution| database::same(&claim["execution"], execution))
    {
        return false;
    }
    let Some(reference) = claim["resourceRef"].as_str() else {
        return false;
    };
    let state = claim["state"].as_str().unwrap_or("");
    request.resources.iter().any(|resource| {
        if !super::scopes::resource_conflicts(reference, &resource.resource_ref) {
            return false;
        }
        let relaxed = request.relaxed_primary == Some(resource.resource_ref.as_str())
            && reference.starts_with("file:")
            && matches!(state, "draining" | "reconciling");
        !relaxed
    })
}

pub(super) fn reclaimable_on_reserve(claim: &Value) -> bool {
    legacy_reason(claim, &Mode::Abandoned).is_some()
}

fn legacy_reason(claim: &Value, mode: &Mode<'_>) -> Option<&'static str> {
    let state = claim["state"].as_str().unwrap_or("");
    if state == "released" {
        return None;
    }
    let alive: &dyn Fn(&RecordedProcess<'_>) -> bool = match mode {
        Mode::Boot { recorder_alive, .. } => recorder_alive,
        Mode::Abandoned => &recorder_not_alive,
    };
    if claim_recorder_alive(claim, alive) || live_open_handle(claim, mode, alive) {
        return None;
    }
    match mode {
        Mode::Abandoned => match state {
            "reconciling" | "draining" => Some(OWNER_DEAD),
            _ => None,
        },
        Mode::Boot { current_epoch, .. } => {
            let epoch = claim_epoch(claim);
            Some(if !epoch.is_empty() && epoch != *current_epoch {
                HOST_RESTARTED
            } else {
                STALE_OWNER
            })
        }
    }
}

fn claim_epoch(claim: &Value) -> &str {
    claim["hostEpoch"]
        .as_str()
        .filter(|epoch| !epoch.is_empty())
        .or_else(|| {
            claim["recorder"]["hostId"]
                .as_str()
                .filter(|epoch| !epoch.is_empty())
        })
        .or_else(|| {
            claim["owner"]["hostEpoch"]
                .as_str()
                .filter(|epoch| !epoch.is_empty())
        })
        .unwrap_or("")
}

fn release_legacy(
    connection: &Connection,
    mut claim: Value,
    reason: &str,
    now: &str,
) -> Result<ReapedClaim, ResourceError> {
    let claim_id = text(&claim["claimId"])?.to_owned();
    let resource_ref = text(&claim["resourceRef"])?.to_owned();
    let previous_state = text(&claim["state"])?.to_owned();
    let unknown = if claim.get("evidenceCalls").is_none() || claim["evidenceCalls"].is_null() {
        Vec::new()
    } else {
        ids(&claim["evidenceCalls"])?
    };
    let revision = next_revision(&claim)?;
    let closure_id = format!(
        "closure-{}",
        javascript_json_digest(&json!([claim_id, revision, reason, now]))
            .map_err(|_| ResourceError::Limit)?
    );
    claim["revision"] = revision;
    claim["state"] = "released".into();
    claim["releaseReason"] = reason.into();
    claim["releaseProof"] = reason.into();
    claim["releaseAuthorityRef"] = "resource-claim-reaper".into();
    claim["releasedUnknownCalls"] = json!(unknown);
    claim["releasedAt"] = now.into();
    claim["updatedAt"] = now.into();
    put_claim(connection, &claim)?;
    let execution = peer_protocol::normalize_session_execution_identity(&claim["execution"])
        .ok_or(ResourceError::Invalid)?;
    let receipt = json!({
        "closureId": closure_id,
        "claimId": claim_id,
        "claimRevision": claim["revision"],
        "execution": claim["execution"],
        "resourceRef": resource_ref,
        "unknownCalls": unknown,
        "authorityRef": "resource-claim-reaper",
        "proof": "verified_dead",
        "releaseReason": reason,
        "scope": "managed_execution",
        "at": now,
    });
    if database::get(connection, "closures", &closure_id)?.is_none() {
        connection.execute(
            "INSERT INTO closures VALUES(?,?,?,?,?,?)",
            rusqlite::params![
                closure_id,
                execution.plan_id,
                execution.session_id,
                execution.execution_epoch,
                resource_ref,
                super::sql_json(&receipt)?,
            ],
        )?;
        connection.execute(
            "INSERT INTO resource_events(resource,operationId) VALUES(?,?)",
            rusqlite::params![resource_ref, format!("claim-reap:{closure_id}")],
        )?;
    }
    Ok(ReapedClaim {
        claim_id,
        resource_ref,
        reason: reason.to_owned(),
        owner_kind: "legacy_plan".into(),
        previous_state,
    })
}

fn recorder_not_alive(_: &RecordedProcess<'_>) -> bool {
    false
}

fn claim_recorder_alive(claim: &Value, alive: &dyn Fn(&RecordedProcess<'_>) -> bool) -> bool {
    let mut found = Vec::new();
    collect_recorders(claim, &mut found);
    found.iter().any(alive)
}

fn live_open_handle(
    claim: &Value,
    mode: &Mode<'_>,
    alive: &dyn Fn(&RecordedProcess<'_>) -> bool,
) -> bool {
    open_handles(claim).any(|handle| {
        let mut found = Vec::new();
        collect_recorders(handle, &mut found);
        if let Some(metadata) = handle.get("metadata") {
            collect_recorders(metadata, &mut found);
        }
        match mode {
            // The previous process is gone. A handle counts only when it names
            // a process this boot can still prove is the same one.
            Mode::Boot { .. } => found.iter().any(alive),
            // This process is still running. A handle with no pid is a writer
            // we have not finished; one whose recorded process is dead is not.
            Mode::Abandoned => found.is_empty() || found.iter().any(alive),
        }
    })
}

fn collect_recorders<'a>(value: &'a Value, out: &mut Vec<RecordedProcess<'a>>) {
    consider_recorder(value, out);
    for key in ["recorder", "ownerRecorder"] {
        if let Some(nested) = value.get(key) {
            consider_recorder(nested, out);
        }
    }
}

fn consider_recorder<'a>(value: &'a Value, out: &mut Vec<RecordedProcess<'a>>) {
    let pid = value
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok())
        .unwrap_or(0);
    let pid_start = value.get("pidStart").and_then(Value::as_str).unwrap_or("");
    if pid == 0 || pid_start.is_empty() {
        return;
    }
    out.push(RecordedProcess {
        pid,
        pid_start,
        boot_id: value.get("bootId").and_then(Value::as_str).unwrap_or(""),
        host_id: value.get("hostId").and_then(Value::as_str).unwrap_or(""),
    });
}
