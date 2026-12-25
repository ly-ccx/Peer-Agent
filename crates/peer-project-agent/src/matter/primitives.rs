//! ADR 159 collaboration primitives. Files stay on disk; SQLite stores pointers,
//! events and run leases. Document and input failures stay recoverable.

mod diagnostics;
mod successor;
use super::contract::*;
use super::spec_files::validate_artifact_text;
use super::*;
use crate::worktree::GoalWorktreeAdapter;
use peer_store::{
    MatterFiles, WrittenArtifact,
    matter::{MatterArtifactRecord, MatterEventDraft, MatterEventRow, MatterStoreError},
};
use std::{
    collections::HashSet,
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

const HANDOFF_PACK_LIMIT: usize = 8192;
const MATTER_PREVIEW_BYTES: u64 = 16 * 1024;

pub(crate) fn normalize_matter_read_offsets(args: &mut Value) {
    const MAX_SAFE_INTEGER: u64 = (1 << f64::MANTISSA_DIGITS) - 1;
    // The permission digest requires JS-safe integers. Both values already
    // request EOF because the managed artifact size limit is much smaller.
    for key in ["reportOffset", "specOffset"] {
        if let Some(value) = args.get_mut(key)
            && value
                .as_u64()
                .is_some_and(|offset| offset > MAX_SAFE_INTEGER)
        {
            *value = json!(MAX_SAFE_INTEGER);
        }
    }
}

pub(super) struct CollaborationEvent<'a> {
    pub(super) kind: &'a str,
    pub(super) role: &'a str,
    pub(super) author: &'a str,
    pub(super) run_id: Option<String>,
    pub(super) reply_to: Option<String>,
    pub(super) blocking: bool,
    pub(super) body: &'a str,
    pub(super) payload: Value,
    pub(super) artifact_path: Option<String>,
    pub(super) artifact_sha: Option<String>,
    pub(super) event_id: &'a str,
}

impl From<CollaborationEvent<'_>> for MatterEventDraft {
    fn from(event: CollaborationEvent<'_>) -> Self {
        Self {
            event_id: event.event_id.to_owned(),
            kind: event.kind.to_owned(),
            author_role: event.role.to_owned(),
            author_id: event.author.to_owned(),
            run_id: event.run_id,
            reply_to_event_id: event.reply_to,
            blocking: event.blocking,
            body: event.body.to_owned(),
            payload_json: event.payload.to_string(),
            artifact_path: event.artifact_path,
            artifact_sha256: event.artifact_sha,
            created_at: now(),
        }
    }
}

#[derive(Clone, Copy)]
struct CleanupAuthority<'a> {
    supervisor: &'a crate::SessionSupervisor,
    holds_lease: bool,
    retire_branch: Option<bool>,
}

pub(crate) fn cancel_cleanup_flags(args: &Value) -> Result<(bool, bool)> {
    let invalid = || MatterError::Rejected("INVALID_ARGUMENTS");
    let cleanup = match args.get("cleanupWorktree") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(invalid()),
    };
    let force = match args.get("force") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(invalid()),
    };
    if force && (!cleanup || args["scope"].as_str().unwrap_or("matter") != "matter") {
        return Err(invalid());
    }
    Ok((cleanup, force))
}

pub(crate) enum ResumeChoice {
    Fresh,
    Continue(String),
    Degrade { events: String },
    RefuseUnknown,
}

struct DispatchRequest<'a> {
    operation_id: &'a str,
    title: &'a str,
    worker_title: Option<&'a str>,
    goal: &'a str,
    constraints: Vec<String>,
    done_means: String,
    spec_body: &'a str,
    instruction: Option<&'a str>,
    workspace_mode: &'a str,
    workspace_mode_explicit: Option<&'a str>,
    task_kind: Option<contract::TaskKind>,
    access_mode: Option<contract::AccessMode>,
    workspace_binding: Option<contract::WorkspaceBinding>,
    target_repo: Option<&'a str>,
    base_ref: Option<&'a str>,
    base_sha: Option<&'a str>,
}

impl MatterService {
    pub(crate) fn execute_primitive(
        &self,
        scope: &str,
        capability: &str,
        args: &Value,
    ) -> Result<Value> {
        match capability {
            "local.matter.matter_dispatch" => self.matter_dispatch(scope, args),
            "local.matter.matter_read" => self.matter_read(scope, args),
            "local.matter.matter_diagnostics" => self.matter_diagnostics(scope, args),
            "local.matter.matter_post" => self.matter_post(scope, args, "parent_bot"),
            "local.matter.matter_submit" => self.matter_submit(scope, args, false),
            "local.matter.matter_resolve" => self.matter_resolve(scope, args),
            "local.matter.handoff_run" => self.matter_handoff_run(scope, args),
            _ => Err(invalid()),
        }
    }
}

struct SupervisedRun<'a> {
    activation: Option<successor::Activation<'a>>,
    contract: &'a ValidatedContract,
    scope: &'a str,
    matter_id: &'a str,
    summary: &'a crate::WorkSessionSummary,
    plan: &'a Value,
    execution_mode: &'a str,
    operation: &'a str,
    spec: &'a WrittenArtifact,
    previous: Option<String>,
}

pub struct LiveDispatch<'a> {
    pub scope: &'a str,
    pub workspace: &'a Path,
    pub conversation_id: &'a str,
    pub anchors: &'a [String],
    pub holds_lease: bool,
}

impl MatterService {
    pub(crate) fn close_external_session_meta(
        &self,
        matter: &str,
        session: &str,
        epoch: u64,
    ) -> Result<()> {
        let mut meta = self.meta(matter, session);
        if meta["epoch"].as_u64() != Some(epoch) || meta["externalSessionAlive"] != true {
            return Ok(());
        }
        // A stopped driver may still hold a durable resumption reference.
        meta["externalSessionAlive"] = json!(false);
        meta["externalSessionResumable"] = json!(
            meta["externalSessionRef"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
        );
        MatterFiles::new(&self.home)
            .write_run_meta(matter, session, &meta.to_string())
            .map_err(file_error)?;
        Ok(())
    }
}

pub(crate) fn remember_external_session(
    home: &Path,
    matter_id: &str,
    run_id: &str,
    session_ref: &str,
    control: Option<&str>,
) -> Result<()> {
    if session_ref.is_empty() || !valid_run_token(run_id) {
        return Ok(());
    }
    let service = MatterService::new(home);
    let mut meta = service.meta(matter_id, run_id);
    meta["externalSessionRef"] = json!(session_ref);
    meta["controlFingerprint"] = json!(control);
    meta["externalSessionEpoch"] = json!(meta["epoch"].as_u64().unwrap_or_default());
    meta["externalSessionAlive"] = json!(true);
    MatterFiles::new(home)
        .write_run_meta(matter_id, run_id, &meta.to_string())
        .map_err(file_error)?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn auto_submit_external(home: &Path, plan: &Value, output: &str) -> Result<()> {
    auto_submit_external_bound(home, plan, output, None).map(|_| ())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ExternalDelivery {
    Submitted,
    Missing,
    WaitingForReply(String),
}

pub(crate) fn auto_submit_external_bound(
    home: &Path,
    plan: &Value,
    output: &str,
    authority: Option<(&str, i64)>,
) -> Result<ExternalDelivery> {
    let Some(matter_id) = plan["delegationOrigin"]["matterId"].as_str() else {
        return Ok(ExternalDelivery::Missing);
    };
    let scope = authority
        .map(|(scope, _)| scope)
        .or_else(|| plan["delegationOrigin"]["workspaceId"].as_str())
        .or_else(|| plan["workspaceId"].as_str())
        .filter(|scope| !scope.is_empty())
        .ok_or(MatterError::Rejected("matter_delivery_scope_unavailable"))?;
    let run_id = super::spec_files::canonical_matter_run_id(plan)
        .ok_or(MatterError::Rejected("matter_delivery_scope_unavailable"))?;
    let epoch = plan["delegationOrigin"]["followUpEpoch"]
        .as_u64()
        .unwrap_or_default();
    let service = MatterService::new(home);
    let delivery = service.store.read(scope, |read| {
        let read = read.ok_or(MatterStoreError::NotFound)?;
        if let Some((_, token)) = authority
            && !read.worker_run_lease_is_current(matter_id, run_id, epoch, token, now_ms())?
        {
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        if read.worker_submission(matter_id, run_id, epoch)?.is_some()
            || (authority.is_none()
                && epoch == 0
                && read.has_matter_submission(matter_id, run_id)?)
        {
            return Ok(ExternalDelivery::Submitted);
        }
        Ok(read
            .open_worker_question(matter_id, run_id, epoch)?
            .map_or(ExternalDelivery::Missing, ExternalDelivery::WaitingForReply))
    })?;
    if delivery != ExternalDelivery::Missing {
        return Ok(delivery);
    }
    let token = authority.map_or(0, |(_, token)| token);
    let staged = service.store.read(scope, |read| {
        read.ok_or(MatterStoreError::NotFound)?
            .staged_delivery(run_id, epoch, token)
    })?;
    let candidate: Option<Value> = staged
        .map(|s| serde_json::from_str(&s).map_err(|_| invalid()))
        .transpose()?;
    let output = candidate
        .as_ref()
        .and_then(|v| v["reportBody"].as_str())
        .unwrap_or(output);
    if output.trim().is_empty() {
        return Ok(ExternalDelivery::Missing);
    }
    if crate::supervisor::gate::error_envelope_with_tools(
        output,
        plan["deliveryToolCount"].as_u64().unwrap_or(0),
    ) {
        let binding = &plan["deliveryBinding"];
        let changed = binding["worktreePath"]
            .as_str()
            .zip(binding["baselineCommit"].as_str())
            .is_some_and(|(path, base)| {
                let head = head_sha(Path::new(path));
                !head.is_empty() && head != base
            });
        let suspect = changed || plan["deliveryToolCount"].as_u64().unwrap_or(0) > 0;
        let code = if suspect {
            "delivery_error_suspected"
        } else {
            "error_stub_rejected"
        };
        service.store.write(scope, |tx| {
            tx.stage_delivery(run_id, epoch, token, code, output)
        })?;
        return Err(MatterError::Rejected(code));
    }
    if let Some(args) = candidate {
        service.submit_worker_delivery(scope, &args, epoch, Some(token), false)?;
        return Ok(ExternalDelivery::Submitted);
    }
    let operation = format!(
        "auto-{}",
        &crate::sha256_json(&json!([run_id, epoch]))[..32]
    );
    service.submit_worker_delivery(
        scope,
        &json!({
            "matterId":matter_id, "operationId":operation, "runId":run_id,
            "shortSummary":"External Worker delivery", "reportBody":output,
        }),
        epoch,
        authority.map(|(_, token)| token),
        true,
    )?;
    Ok(ExternalDelivery::Submitted)
}

fn render_spec(request: &DispatchRequest<'_>, delivery: DeliveryContract) -> String {
    let mut spec = format!(
        "deliveryContract: {}\n{}\n\n# {}\n\n{}\n\n{}",
        json!(delivery),
        super::contract::REPORT_FORMAT,
        request.title,
        request.goal,
        request.spec_body
    );
    if let Some(instruction) = request.instruction {
        spec.push_str("\n\n");
        spec.push_str(instruction);
    }
    spec
}

impl MatterService {
    /// Link the run projection and its host activity in the same transaction
    /// as the control CAS. Never free the active slot on an uncertain stop.
    pub(crate) fn transition_worker(
        &self,
        scope: &str,
        k: &peer_store::matter::worktree_fences::WorkerKey,
        expected: u64,
        event: peer_store::matter::worktree_fences::Stop<'_>,
    ) -> Result<peer_store::matter::worktree_fences::Fence> {
        self.store.write(scope, |tx| -> Result<_> {
            if let peer_store::matter::worktree_fences::Stop::Reaped(proof)
            | peer_store::matter::worktree_fences::Stop::Reconciled(proof) = &event
                && let Some(fence) = tx.worker_fence(k)?
                && !fence.fenced
                && fence.proof.as_deref() == Some(*proof)
            {
                return Ok(fence);
            }
            let fence = tx.transition_worker(k, expected, event)?;
            let Some(id) = tx.session_owner(&k.session_id)? else {
                return Ok(fence);
            };
            let mut doc = match tx.get(&id) {
                Ok(doc) => doc,
                Err(MatterStoreError::NotFound) => return Ok(fence),
                Err(error) => return Err(error.into()),
            };
            let versions = current_versions(&doc);
            if !tx.apply_worker_fence(&id, k)? {
                return Ok(fence);
            }
            doc = tx.get(&id)?;
            let op_id = format!(
                "worker-control-{}",
                crate::sha256_json(&json!([k, fence.version]))
            );
            let op = Operation {
                scope,
                id: &op_id,
                actor: Actor::Host,
                memory_refs: &[],
            };
            op.record(
                tx,
                &doc,
                "status_changed",
                "",
                json!({
                    "sessionId": k.session_id,
                    "followUpEpoch": k.follow_up_epoch,
                    "disposition": fence.disposition,
                    "fenced": fence.fenced,
                    "stopProofRef": fence.proof,
                }),
            )?;
            bump(&mut doc, true);
            tx.replace(&id, versions, &doc)?;
            Ok(fence)
        })
    }
}

fn run_document(mode: &str, state: &str, host_status: &str, session: &str, run_id: &str) -> Value {
    json!({
        "role": "worker",
        "executionMode": mode,
        "state": state,
        "hostStatus": host_status,
        "runId": run_id,
        "sessionId": session,
        "startedAt": now(),
    })
}

fn pointer(kind: &str, written: &WrittenArtifact) -> Value {
    json!({
        "kind": kind,
        "relativePath": written.relative_path,
        "sha256": written.sha256,
        "bytes": written.bytes,
    })
}

fn event_json(row: &MatterEventRow) -> Value {
    json!({
        "seq": row.seq,
        "eventId": row.event_id,
        "kind": row.kind,
        "authorRole": row.author_role,
        "authorId": row.author_id,
        "runId": row.run_id,
        "replyTo": row.reply_to_event_id,
        "blocking": row.blocking,
        "body": row.body,
        "payload": serde_json::from_str::<Value>(&row.payload_json).unwrap_or(json!({})),
        "artifactPath": row.artifact_path,
        "artifactSha256": row.artifact_sha256,
        "createdAt": row.created_at,
    })
}

fn artifact_path_allowed(path: &str) -> bool {
    if matches!(path, "spec.md" | "report.md" | "diff.json" | "run-brief.md") {
        return true;
    }
    if let Some(rest) = path.strip_prefix("spec/v")
        && let Some(number) = rest.strip_suffix(".md")
    {
        return !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
    }
    let mut parts = path.split('/');
    if parts.next() != Some("runs") {
        return false;
    }
    let Some(run) = parts.next() else {
        return false;
    };
    let Some(file) = parts.next() else {
        return false;
    };
    if parts.next().is_some() || !valid_run_token(run) {
        return false;
    }
    file == "report.md"
        || file == "diff.json"
        || file == "run-brief.md"
        || (file.starts_with("report.v")
            && file.ends_with(".md")
            && file.len() > "report.v.md".len())
}

fn required_text<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .filter(|text| !text.is_empty())
        .ok_or_else(invalid)
}

fn create_operation(operation: &str) -> String {
    format!("c-{}", &crate::sha256_hex(operation.as_bytes())[..32])
}

fn run_id_for(operation: &str) -> String {
    format!("r{}", &crate::sha256_hex(operation.as_bytes())[..20])
}

pub(super) fn event_id(operation: &str, kind: &str) -> String {
    format!(
        "e{}",
        &crate::sha256_hex(format!("{kind}:{operation}").as_bytes())[..20]
    )
}

fn valid_run_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn file_error(error: peer_store::MatterFileError) -> MatterError {
    match error {
        peer_store::MatterFileError::TooLarge { bytes, limit } => MatterError::ArtifactTooLarge {
            field: "artifact",
            bytes,
            limit,
        },
        peer_store::MatterFileError::Secret(_) | peer_store::MatterFileError::InvalidId => {
            invalid()
        }
        peer_store::MatterFileError::NotFound => MatterError::Store(MatterStoreError::NotFound),
        peer_store::MatterFileError::Escape | peer_store::MatterFileError::Io(_) => {
            MatterError::Store(MatterStoreError::Unavailable)
        }
    }
}

#[cfg(test)]
mod supersession_tests;

#[cfg(test)]
mod tests;

pub(crate) use external_run::admit_external_run;
pub(crate) use external_run::beat_external_lease;
pub(crate) use external_run::beat_external_lease_status;
pub(crate) use external_run::external_resume;
use external_run::head_sha;
pub(crate) use external_run::release_external_lease;
use external_run::require_worktree_receipt;
mod cancel;
mod cleanup;
mod delivery;
mod dispatch;
mod external_run;
mod handoff;
mod ledger;
mod post;
mod read;
mod resolve;
mod revision;
mod run_delivery;
mod supervised_dispatch;
