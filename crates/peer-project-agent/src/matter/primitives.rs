//! ADR 159 collaboration primitives. Files stay on disk; SQLite stores pointers,
//! events and run leases. Document and input failures stay recoverable.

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
            "local.matter.matter_post" => self.matter_post(scope, args, "parent_bot"),
            "local.matter.matter_submit" => self.matter_submit(scope, args, false),
            "local.matter.matter_resolve" => self.matter_resolve(scope, args),
            "local.matter.handoff_run" => self.matter_handoff_run(scope, args),
            _ => Err(invalid()),
        }
    }

    pub fn matter_dispatch(&self, scope: &str, args: &Value) -> Result<Value> {
        if args.get("profile").is_some() {
            return Err(MatterError::Rejected("SUPERVISED_DISPATCH_REQUIRED"));
        }
        let request = self.dispatch_request(args)?;
        if args["isolation"] == "worktree" {
            return Err(MatterError::Rejected("SUPERVISED_WORKTREE_REQUIRED"));
        }
        let delivery = args
            .get("deliveryContract")
            .cloned()
            .map(serde_json::from_value::<DeliveryContract>)
            .transpose()
            .map_err(|_| invalid())?;
        let mut fingerprint = json!({
            "title": request.title,
            "goal": request.goal,
            "constraints": request.constraints,
            "doneMeans": request.done_means,
            "specBody": request.spec_body,
            "instruction": request.instruction,
            "workspaceMode": request.workspace_mode,
            "targetRepo": request.target_repo,
            "baseRef": request.base_ref,
            "baseSha": request.base_sha,
        });
        if let Some(contract) = delivery {
            fingerprint["deliveryContract"] = json!(contract);
        }
        if let Some(receipt) = self.replay(scope, request.operation_id, &fingerprint)? {
            return Ok(receipt);
        }
        let access_mode = if let Some(mode) = request.access_mode {
            mode
        } else if request.workspace_mode_explicit == Some("read_only")
            || args["isolation"] == "read_only"
        {
            contract::AccessMode::ReadOnly
        } else if request.workspace_mode_explicit.is_some() {
            contract::AccessMode::WorkspaceWrite
        } else if delivery == Some(DeliveryContract::ResearchReport) {
            contract::AccessMode::ReadOnly
        } else {
            contract::AccessMode::WorkspaceWrite
        };
        let read_only = access_mode == contract::AccessMode::ReadOnly;
        let effective_task_kind = request.task_kind.unwrap_or(if read_only {
            contract::TaskKind::Research
        } else {
            contract::TaskKind::General
        });
        let effective_delivery = delivery.unwrap_or(if read_only {
            DeliveryContract::ResearchReport
        } else {
            DeliveryContract::ConditionalFix
        });
        let frozen = ExecutionContract::root_orthogonal(
            effective_task_kind,
            access_mode,
            contract::WorkspaceBinding::InPlace,
            effective_delivery,
            request.operation_id,
        )?;
        frozen.validate_delivery(false)?;
        let brief = Brief {
            title: request.title.to_owned(),
            goal: request.goal.to_owned(),
            constraints: request.constraints.clone(),
            done_means: DoneMeans::Text(request.done_means.clone()),
        };
        let created = self.create_user(scope, &create_operation(request.operation_id), brief)?;
        let matter_id = created.receipt["matterId"]
            .as_str()
            .ok_or_else(invalid)?
            .to_owned();
        let run_id = run_id_for(request.operation_id);
        let session_id = run_id.clone();
        let files = MatterFiles::new(&self.home);
        let spec = render_spec(&request, frozen.delivery());
        let written = files.write_spec(&matter_id, 1, &spec).map_err(file_error)?;
        self.register(scope, &matter_id, "spec", "", 1, &written)?;
        let worktree = request
            .target_repo
            .filter(|path| Path::new(path).is_dir())
            .map(str::to_owned);
        let execution_mode = if read_only {
            "read_only_research"
        } else {
            "write"
        };
        let mut meta = json!({
            "runId": run_id,
            "sessionId": session_id,
            "epoch": 0,
            "executionMode": execution_mode,"deliveryContract":frozen.delivery(),
            "closed": false,
            "unknownOutcome": false,
            "externalSessionAlive": false,
            "baseSha": request.base_sha.unwrap_or(""),
            "baseRef": request.base_ref.unwrap_or(""),
            "workspaceMode": request.workspace_mode,
        });
        if let Some(path) = &worktree {
            meta["worktree"] = json!(path);
        }
        files
            .write_run_meta(&matter_id, &run_id, &meta.to_string())
            .map_err(file_error)?;
        self.with_doc(scope, &matter_id, |tx, doc| {
            activate_run(doc, &run_id)?;
            tx.link_run(&matter_id, &session_id, 0, &{
                let mut row =
                    run_document(execution_mode, "running", "running", &session_id, &run_id);
                row["executionContract"] = json!(frozen);
                row
            })?;
            Ok(())
        })?;
        self.append_event(
            scope,
            &matter_id,
            CollaborationEvent {
                kind: "run_started",
                role: "host",
                author: "host",
                run_id: Some(run_id.clone()),
                reply_to: None,
                blocking: false,
                body: "Run started.",
                payload: json!({"runId": run_id, "sessionId": session_id}),
                artifact_path: Some(written.relative_path.clone()),
                artifact_sha: Some(written.sha256.clone()),
                event_id: &event_id(request.operation_id, "run"),
            },
        )?;
        let lease = self
            .store
            .acquire_run_lease(scope, &matter_id, &run_id, now_ms())?;
        meta["leaseToken"] = json!(lease.fencing_token);
        files
            .write_run_meta(&matter_id, &run_id, &meta.to_string())
            .map_err(file_error)?;
        let receipt = json!({
            "ok": true,
            "matterId": matter_id,
            "runId": run_id,
            "deduped": false,
            "revision": 2,
            "leaseToken": lease.fencing_token,
            "specArtifact": pointer("spec", &written),
        });
        self.remember(scope, request.operation_id, &fingerprint, receipt)
    }

    pub fn matter_read(&self, scope: &str, args: &Value) -> Result<Value> {
        self.matter_read_bound(scope, args, None)
    }

    pub(crate) fn matter_read_bound(
        &self,
        scope: &str,
        args: &Value,
        bound_spec: Option<&(u64, String)>,
    ) -> Result<Value> {
        let id = required_text(args, "matterId")?;
        let offset = |key| match args.get(key) {
            None => Ok(0),
            Some(value) => value.as_u64().ok_or_else(invalid),
        };
        let report_offset = offset("reportOffset")?;
        let spec_offset = offset("specOffset")?;
        let after = args["afterSeq"].as_i64().unwrap_or(0).max(0);
        let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 200) as u32;
        let detail = self.get_detail(
            scope,
            id,
            &DetailPage {
                run_limit: Some(1),
                activity_limit: Some(1),
                ..Default::default()
            },
            true,
        )?;
        let events = self.collaboration_events(scope, id, after, limit)?;
        let matter = &detail["matter"];
        let versioned_spec = if args["includeSpec"] == true
            && let Some((revision, sha)) = bound_spec
        {
            if matter["briefRevision"].as_u64() != Some(*revision)
                || matter["specArtifact"]["sha256"].as_str() != Some(sha.as_str())
            {
                return Err(MatterError::Rejected("matter_worker_spec_changed"));
            }
            Some(format!("spec/v{revision}.md"))
        } else {
            None
        };
        let mut result = json!({
            "ok": true,
            "matterId": id,
            "lifecycleState": matter["lifecycleState"],
            "waitingOn": matter.get("waitingOn").cloned().unwrap_or(Value::Null),
            "status": matter["status"],
            "revision": matter["revision"],
            "briefRevision": matter["briefRevision"],
            "number": matter["number"],
            "title": matter["title"],
            "activeRunId": matter["activeRunId"],
            "candidateReview": matter["candidateReview"],
            "activeRun": detail["activeRun"],
            "latestRun": detail["runs"].get(0).map(summarize_run),
            "events": events["events"],
            "latestSeq": events["latestSeq"],
            "specArtifact": matter.get("specArtifact").cloned().unwrap_or(Value::Null),
            "latestReportArtifact": matter.get("latestReportArtifact").cloned().unwrap_or(Value::Null),
            "latestDiffArtifact": matter.get("latestDiffArtifact").cloned().unwrap_or(Value::Null),
            "diffSummary": matter.get("diffSummary").cloned().unwrap_or(Value::Null),
            "readHint": "Artifact paths are Matter-relative. Use includeReport/includeSpec (MCP: include_report/include_spec) for text. Continue with reportNextOffset/specNextOffset.",
        });
        let files = MatterFiles::new(&self.home);
        for (flag, pointer, offset, fields) in [
            (
                "includeReport",
                "latestReportArtifact",
                report_offset,
                [
                    "reportContent",
                    "reportBytes",
                    "reportTruncated",
                    "reportOffset",
                    "reportNextOffset",
                ],
            ),
            (
                "includeSpec",
                "specArtifact",
                spec_offset,
                [
                    "specContent",
                    "specBytes",
                    "specTruncated",
                    "specOffset",
                    "specNextOffset",
                ],
            ),
        ] {
            if args[flag] == true
                && let Some(path) = matter[pointer]["relativePath"].as_str()
            {
                if !artifact_path_allowed(path) {
                    return Err(invalid());
                }
                let (data, actual, total_bytes) = if flag == "includeSpec"
                    && let (Some(path), Some((_, sha))) = (&versioned_spec, bound_spec)
                {
                    let slice = files
                        .read_artifact_slice(id, path, 0, peer_store::MAX_MATTER_ARTIFACT_BYTES)
                        .map_err(file_error)?;
                    if slice.bytes.len() as u64 != slice.total_bytes
                        || crate::sha256_hex(&slice.bytes) != *sha
                    {
                        return Err(MatterError::Rejected("matter_worker_spec_changed"));
                    }
                    let actual = offset.min(slice.total_bytes);
                    let end = actual
                        .saturating_add(MATTER_PREVIEW_BYTES)
                        .min(slice.total_bytes);
                    (
                        slice.bytes[actual as usize..end as usize].to_vec(),
                        actual,
                        slice.total_bytes,
                    )
                } else {
                    let slice = files
                        .read_artifact_slice(id, path, offset, MATTER_PREVIEW_BYTES)
                        .map_err(file_error)?;
                    (slice.bytes, slice.offset, slice.total_bytes)
                };
                let skip = if actual == 0 {
                    0
                } else {
                    data.iter()
                        .take(3)
                        .take_while(|byte| (**byte & 0xc0) == 0x80)
                        .count()
                };
                let start = actual + skip as u64;
                let page = &data[skip..];
                let more_bytes = start + (page.len() as u64) < total_bytes;
                let preview = match std::str::from_utf8(page) {
                    Ok(text) => text,
                    Err(error) if more_bytes && error.error_len().is_none() => {
                        std::str::from_utf8(&page[..error.valid_up_to()])
                            .expect("validated UTF-8 prefix")
                    }
                    Err(_) => return Err(MatterError::Rejected("MATTER_ARTIFACT_INVALID_UTF8")),
                };
                let end = start + preview.len() as u64;
                let next = (end < total_bytes).then_some(end);
                let [content, bytes, truncated, actual_offset, next_offset] = fields;
                result[content] = json!(preview);
                result[bytes] = json!(total_bytes);
                result[truncated] = json!(next.is_some());
                result[actual_offset] = json!(start);
                result[next_offset] = json!(next);
            }
        }
        Ok(result)
    }

    /// Read-only list of Matters owned by the same `(scope, owner_bot_id)` for
    /// a delegated Worker. Strips host paths, redacts credential patterns, and
    /// labels all entries as untrusted historical data.
    pub(crate) fn matter_list_worker_reference(
        &self,
        scope: &str,
        include_closed: bool,
        limit: u32,
    ) -> Result<Value> {
        let limit = limit.clamp(1, 50);
        let listed = self.list(
            scope,
            &ListPage {
                limit: Some(limit),
                delivered_limit: Some(limit),
                ..Default::default()
            },
        )?;
        let summarize = |group: &str| -> Vec<Value> {
            listed[group]
                .as_array()
                .into_iter()
                .flatten()
                .take(limit as usize)
                .map(|row| {
                    let title = row["title"]
                        .as_str()
                        .map(peer_store::memory_markdown::redact_credential_text)
                        .unwrap_or_default();
                    let mut item = json!({
                        "matterId": row["matterId"],
                        "number": row["number"],
                        "title": title,
                        "status": row["status"],
                        "lifecycleState": row["lifecycleState"],
                        "revision": row["revision"],
                        "activeRunId": row["activeRunId"],
                        "latestRunHostStatus": row["latestRunHostStatus"],
                        "updatedAt": row["updatedAt"],
                    });
                    if row["latestReportArtifact"].is_object() {
                        item["reportReady"] = json!(true);
                        item["reportHint"] = json!(
                            "Use matter_read with include_report=true (or includeReport=true)."
                        );
                    }
                    item
                })
                .collect()
        };
        let mut out = json!({
            "ok": true,
            "readOnlyReference": true,
            "trustBoundary": "untrusted_historical_matter_data",
            "needsYou": summarize("needsYou"),
            "active": summarize("active"),
        });
        if include_closed {
            let mut closed = summarize("delivered");
            closed.extend(summarize("cancelled"));
            closed.truncate(limit as usize);
            out["closed"] = json!(closed);
        }
        Ok(out)
    }

    /// Read-only lookup of another Matter owned by the same `(scope, owner_bot_id)`
    /// for a delegated Worker. Enforces `protected_history`, strips `worktreePath`,
    /// redacts credential patterns, and marks output as untrusted historical data.
    pub(crate) fn matter_read_worker_reference(&self, scope: &str, args: &Value) -> Result<Value> {
        let raw = required_text(args, "matterId")?;
        let matter_id = self.resolve_matter_id(scope, raw)?;
        let history_allowed = self.read(scope, |read| {
            let doc = read.ok_or(MatterStoreError::NotFound)?.get(&matter_id)?;
            Ok(activity::protected_history(&doc))
        })?;
        let mut resolved_args = args.clone();
        resolved_args["matterId"] = json!(matter_id);
        if !history_allowed {
            resolved_args["includeSpec"] = json!(false);
            resolved_args["includeReport"] = json!(false);
        }
        let mut output = self.matter_read(scope, &resolved_args)?;
        if !history_allowed {
            output["events"] = json!([]);
            output["historyWithheld"] = json!(true);
            if let Some(obj) = output.as_object_mut() {
                for key in [
                    "specContent",
                    "reportContent",
                    "specArtifact",
                    "latestReportArtifact",
                    "latestDiffArtifact",
                ] {
                    obj.remove(key);
                }
            }
        }
        for key in ["activeRun", "latestRun"] {
            if let Some(run) = output[key].as_object_mut() {
                run.remove("worktreePath");
            }
        }
        for field in ["title", "specContent", "reportContent"] {
            if let Some(text) = output[field].as_str() {
                output[field] = json!(peer_store::memory_markdown::redact_credential_text(text));
            }
        }
        if let Some(events) = output["events"].as_array_mut() {
            for event in events {
                if let Some(body) = event["body"].as_str() {
                    event["body"] =
                        json!(peer_store::memory_markdown::redact_credential_text(body));
                }
            }
        }
        output["readOnlyReference"] = json!(true);
        output["trustBoundary"] = json!("untrusted_historical_matter_data");
        Ok(output)
    }

    pub fn matter_post(&self, scope: &str, args: &Value, default_role: &str) -> Result<Value> {
        self.matter_post_with_authority(scope, args, default_role, None)
    }

    pub(crate) fn matter_post_with_authority(
        &self,
        scope: &str,
        args: &Value,
        default_role: &str,
        worker_authority: Option<(&str, u64, i64)>,
    ) -> Result<Value> {
        let id = required_text(args, "matterId")?;
        let operation = required_text(args, "operationId")?;
        validate_key(operation)?;
        let kind = required_text(args, "kind")?;
        let body = required_text(args, "body")?;
        validate_artifact_text(body, "body")?;
        let role = args["authorRole"].as_str().unwrap_or(default_role);
        if !matches!(role, "parent_bot" | "worker" | "owner" | "host") {
            return Err(invalid());
        }
        if role == "worker" && !matches!(kind, "progress" | "question") {
            return Err(MatterError::Rejected("RUN_CLOSED"));
        }
        if !matches!(
            kind,
            "progress" | "question" | "reply" | "needs_you" | "revision_request"
        ) {
            return Err(invalid());
        }
        let fingerprint = json!([
            "post",
            id,
            kind,
            body,
            args["expectedRevision"],
            args["replyTo"],
            args["mustFix"],
            args["detailMarkdown"],
            role
        ]);
        if let Some(receipt) = self.replay(scope, operation, &fingerprint)? {
            if let Some((run, epoch, _)) = worker_authority {
                let event_id = receipt["eventId"].as_str().ok_or_else(invalid)?;
                let event = self.find_event(scope, id, event_id)?;
                if !event.is_some_and(|event| {
                    event.run_id.as_deref() == Some(run)
                        && serde_json::from_str::<Value>(&event.payload_json).is_ok_and(|payload| {
                            payload["followUpEpoch"].as_u64().unwrap_or(0) == epoch
                        })
                }) {
                    return Err(MatterStoreError::OperationConflict.into());
                }
            }
            return Ok(receipt);
        }
        let expected = args["expectedRevision"].as_u64();
        let autonomous = kind == "revision_request" && role == "parent_bot";
        let _guard = autonomous
            .then(|| self.successor_guard(scope, id))
            .transpose()?;
        if autonomous
            && let Some(receipt) =
                self.retry_breaker(scope, id, operation, &fingerprint, expected)?
        {
            return Ok(receipt);
        }
        let reply_to = args["replyTo"].as_str();
        let blocking = match kind {
            "progress" | "reply" | "revision_request" => false,
            "question" => args["blocking"].as_bool().unwrap_or(true),
            _ => true,
        };
        let is_run_message = matches!(kind, "reply" | "revision_request");
        let event_id = event_id(operation, "post");
        let (event, appended) = self.store.write(scope, |tx| -> Result<_> {
            let mut doc = tx.get(id)?;
            let versions = current_versions(&doc);
            if let Some(revision) = expected
                && versions.revision != revision
            {
                return Err(MatterStoreError::RevisionConflict {
                    revision: versions.revision,
                    brief_revision: doc["briefRevision"].as_u64().unwrap_or_default(),
                }
                .into());
            }
            let active = doc["activeRunId"].as_str();
            let mut run_id = active.map(str::to_owned);
            let mut payload = json!({
                "options": args["options"],
                "recommended": args["recommended"],
                "refs": args["refs"],
                "mustFix": args["mustFix"],
                "blocking": blocking,
            });
            if let Some((run, epoch, token)) = worker_authority {
                if !tx.worker_run_lease_is_current(id, run, epoch, token, now_ms())?
                    || active.is_some_and(|active| active != run)
                {
                    return Err(MatterError::Rejected("LEASE_REQUIRED"));
                }
                run_id = Some(run.to_owned());
                payload["followUpEpoch"] = json!(epoch);
            }
            if role == "worker"
                && run_id
                    .as_deref()
                    .is_some_and(|run| self.run_closed(id, run))
            {
                return Err(MatterError::Rejected("RUN_CLOSED"));
            }
            if let Some(event) = tx.matter_event(id, &event_id)? {
                return Ok((event, false));
            }
            let target = if is_run_message && let Some(reply_to) = reply_to {
                tx.matter_event(id, reply_to)?
            } else if kind == "reply" {
                let run = active.ok_or_else(invalid)?;
                let fact = tx.run_by_identity(id, run, None)?.ok_or_else(invalid)?;
                if fact["hostStatus"] != "waiting_agent" {
                    return Err(invalid());
                }
                let epoch = fact["followUpEpoch"].as_u64().unwrap_or(0);
                let question = tx
                    .open_worker_question(id, run, epoch)?
                    .ok_or_else(invalid)?;
                tx.matter_event(id, &question)?
            } else {
                None
            };
            let stale = if let Some(target) = &target {
                self.target_run_is_stale(tx, &doc, target)?
            } else {
                false
            };
            if is_run_message {
                let parked =
                    kind == "reply" && !stale && doc["waiting"]["releasedToken"].is_number();
                if parked {
                    if !matches!(role, "owner" | "parent_bot") {
                        return Err(invalid());
                    }
                    tx.answer_parked_question(
                        id,
                        active.ok_or_else(invalid)?,
                        &target.as_ref().ok_or_else(invalid)?.event_id,
                        operation,
                        body,
                    )?;
                }
                payload["resume"] = json!(!stale && !parked);
                if stale {
                    run_id = target.as_ref().and_then(|target| target.run_id.clone());
                    payload["staleRunReply"] = json!(true);
                }
                if let Some(run) = &run_id {
                    payload["runId"] = json!(run);
                    if !stale
                        && let Some(session) = self.meta(id, run)["externalSessionRef"].as_str()
                    {
                        payload["externalSessionRef"] = json!(session);
                    }
                }
            }
            if role == "owner" && is_run_message && !stale {
                if kind == "revision_request"
                    && unresolved_decision(&doc)
                    && doc["needsYouDecision"]["retryLimit"] == true
                {
                    successor::accept_owner_revision(tx, &mut doc, scope, operation, body)?;
                } else {
                    tx.reset_retry_budget(id)?;
                }
            }
            if autonomous && !stale {
                payload["retryBaseline"] = self.retry_baseline(tx, id, run_id.as_deref())?;
                if let Some(session) = run_id.as_deref()
                    && let Some(prior) = tx.run_by_identity(id, session, None)?
                    && let Some(receipt) = tx.answered_gate_for_run(id, &prior)?
                {
                    payload["decisionReceipt"] = receipt;
                }
            }
            let (artifact_path, artifact_sha) = self.spill_detail(tx, id, operation, args)?;
            let event = tx.append_matter_event(
                id,
                CollaborationEvent {
                    kind,
                    role,
                    author: role,
                    run_id: run_id.clone(),
                    reply_to: target
                        .map(|event| event.event_id)
                        .or_else(|| reply_to.map(str::to_owned)),
                    blocking,
                    body,
                    payload,
                    artifact_path,
                    artifact_sha,
                    event_id: &event_id,
                }
                .into(),
            )?;
            doc["latestSeq"] = json!(event.seq);
            if kind == "needs_you" && !unresolved_decision(&doc) {
                if role == "parent_bot" {
                    let draft = DecisionDraft {
                        context: "Matter candidate review".into(),
                        question: body
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                            .chars()
                            .take(300)
                            .collect(),
                        options: args["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .enumerate()
                            .map(|(index, item)| {
                                let label = item
                                    .as_str()
                                    .or_else(|| item["label"].as_str())
                                    .ok_or_else(invalid)?;
                                let id = item["id"]
                                    .as_str()
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| format!("option-{}", index + 1));
                                Ok(DecisionOption {
                                    recommended: args["recommended"].as_str().is_some_and(
                                        |recommended| recommended == id || recommended == label,
                                    ),
                                    id,
                                    label: label.to_owned(),
                                    summary: None,
                                })
                            })
                            .collect::<Result<Vec<_>>>()?,
                        approve_done_means: None,
                    };
                    let mut decision = prepare_decision(&draft, &doc)?;
                    decision["sourceEventId"] = json!(event.event_id);
                    let record = Operation {
                        scope,
                        id: operation,
                        actor: Actor::MainBot(id),
                        memory_refs: &[],
                    };
                    record.record(tx, &doc, "decision_asked", "", decision.clone())?;
                    doc["needsYouDecision"] = decision;
                }
                doc["needsYou"] = json!(true);
            }
            if kind == "revision_request" && !stale {
                if doc["candidateReview"]["candidate"].is_object() {
                    doc["candidateReview"]["phase"] =
                        json!(peer_protocol::project_matter::MatterReviewPhase::RevisionRequested);
                }
                doc["status"] = json!("in_progress");
                doc.as_object_mut().ok_or_else(invalid)?.remove("waiting");
                // A revision request is intent only. It cannot reopen a settled
                // execution, claim a reservation, or erase an unknown outcome.
                // Only the authorized follow-up preparation can publish a successor.
            }
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            Ok((event, true))
        })?;
        if appended {
            self.mirror_event(id, &event);
        }
        if kind == "question" && !event.blocking {
            self.note_parent_attention(
                scope,
                id,
                "matter_question",
                event.run_id.as_deref().unwrap_or(id),
                &event.event_id,
            )?;
        }
        let detail = self.get(scope, id, &DetailPage::default())?;
        let mut receipt = json!({
            "ok": true,
            "deduped": false,
            "matterId": id,
            "eventId": event.event_id,
            "seq": event.seq,
            "lifecycleState": detail["matter"]["lifecycleState"],
            "waitingOn": detail["matter"]["waitingOn"],
            "revision": detail["matter"]["revision"],
        });
        if serde_json::from_str::<Value>(&event.payload_json).map_err(|_| invalid())?["staleRunReply"]
            == true
        {
            receipt["resumed"] = json!(false);
            receipt["staleRunReply"] = json!(true);
        }
        self.remember(scope, operation, &fingerprint, receipt)
    }

    pub fn matter_submit(&self, scope: &str, args: &Value, auto: bool) -> Result<Value> {
        if args.get("deliveryContract").is_some() || args.get("delivery_contract").is_some() {
            return Err(MatterError::Rejected("delivery_contract_frozen"));
        }
        let id = required_text(args, "matterId")?;
        let operation = required_text(args, "operationId")?;
        validate_key(operation)?;
        let summary = required_text(args, "shortSummary")?;
        validate_text(summary, 1000)?;
        let fingerprint = json!(["submit", id, summary, args["reportBody"], auto]);
        if let Some(receipt) = self.replay(scope, operation, &fingerprint)? {
            return Ok(receipt);
        }
        let doc = self.store.read(scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?.get(id)
        })?;
        self.read(scope, |read| {
            crate::orchestration::workbench::guard_matter(
                read.ok_or(MatterStoreError::NotFound)?,
                id,
            )
        })?;
        let late = matches!(doc["status"].as_str(), Some("cancelled" | "delivered"))
            || doc["cancelSettling"] == true;
        let run_id = args["runId"]
            .as_str()
            .map(str::to_owned)
            .or(self.active_run_id(scope, id)?)
            .ok_or_else(invalid)?;
        if !late && self.run_closed(id, &run_id) {
            return Err(MatterError::Rejected("RUN_CLOSED"));
        }
        let report_body = args["reportBody"]
            .as_str()
            .filter(|text| !text.is_empty())
            .unwrap_or(summary);
        validate_artifact_text(report_body, "reportBody")?;
        let files = MatterFiles::new(&self.home);
        let report_version = self
            .store
            .max_artifact_version(scope, id, "report", &run_id)?
            + 1;
        let report = files
            .write_run_report(id, &run_id, report_version as u64, report_body)
            .map_err(file_error)?;
        let versioned_report = WrittenArtifact {
            relative_path: format!("runs/{run_id}/report.v{report_version}.md"),
            bytes: report.bytes,
            sha256: report.sha256.clone(),
        };
        self.register(
            scope,
            id,
            "report",
            &run_id,
            report_version,
            &versioned_report,
        )?;
        let meta = self.meta(id, &run_id);
        let diff = self.collect_diff(&meta);
        let diff_text = serde_json::to_string(&diff).map_err(|_| invalid())?;
        let diff_file = files
            .write_run_diff(id, &run_id, &diff_text)
            .map_err(file_error)?;
        let diff_version = self
            .store
            .max_artifact_version(scope, id, "diff", &run_id)?
            + 1;
        self.register(scope, id, "diff", &run_id, diff_version, &diff_file)?;
        let diff_summary = json!({
            "diffStatus": diff.diff_status,
            "filesChanged": diff.files_changed,
            "insertions": diff.insertions,
            "deletions": diff.deletions,
        });
        let author = if auto { "host" } else { "worker" };
        let event = self.append_event(
            scope,
            id,
            CollaborationEvent {
                kind: "submission",
                role: author,
                author,
                run_id: Some(run_id.clone()),
                reply_to: None,
                blocking: false,
                body: summary,
                payload: json!({
                    "late": late,
                    "autoSynthesized": auto,
                    "openRisks": args["openRisks"],
                    "artifacts": args["artifacts"],
                    "diffSummary": diff_summary,
                    "reportPath": report.relative_path,
                    "diffPath": diff_file.relative_path,
                }),
                artifact_path: Some(versioned_report.relative_path.clone()),
                artifact_sha: Some(versioned_report.sha256.clone()),
                event_id: &event_id(operation, "submit"),
            },
        )?;
        self.note_parent_attention(scope, id, "matter_submission", &run_id, &event.event_id)?;
        if !late {
            self.with_doc(scope, id, |tx, doc| {
                doc["latestSeq"] = json!(event.seq);
                doc["diffSummary"] = diff_summary.clone();
                doc["status"] = json!("in_progress");
                let session = meta["sessionId"].as_str().unwrap_or(&run_id);
                let mode = meta["executionMode"].as_str().unwrap_or("write");
                tx.link_run(
                    id,
                    session,
                    meta["epoch"].as_u64().unwrap_or(0),
                    &run_document(mode, "running", "result_ready", session, &run_id),
                )?;
                Ok(())
            })?;
        }
        let detail = self.get(scope, id, &DetailPage::default())?;
        self.remember(
            scope,
            operation,
            &fingerprint,
            json!({
                "ok": true,
                "deduped": false,
                "late": late,
                "matterId": id,
                "runId": run_id,
                "lifecycleState": detail["matter"]["lifecycleState"],
                "status": detail["matter"]["status"],
                "reportArtifact": pointer("report", &versioned_report),
                "diffArtifact": pointer("diff", &diff_file),
                "diffSummary": diff_summary,
            }),
        )
    }

    /// The Worker submission, its artifact records and its durable receipt
    /// are published together. A retried partial file write reuses the same
    /// version because an uncommitted write has no artifact row.
    pub(crate) fn stage_worker_delivery(
        &self,
        scope: &str,
        args: &Value,
        epoch: u64,
        token: i64,
    ) -> Result<Value> {
        if args.get("deliveryContract").is_some() || args.get("delivery_contract").is_some() {
            return Err(MatterError::Rejected("delivery_contract_frozen"));
        }
        let id = required_text(args, "matterId")?;
        let run = required_text(args, "runId")?;
        validate_key(required_text(args, "operationId")?)?;
        validate_text(required_text(args, "shortSummary")?, 1000)?;
        validate_artifact_text(required_text(args, "reportBody")?, "reportBody")?;
        self.store.write(scope,|tx|{
        if !tx.worker_run_lease_is_current(id,run,epoch,token,now_ms())? || tx.retired_worker(run,epoch)? {return Err(MatterError::Rejected("LEASE_REQUIRED"))}
        let body=args.to_string();
        let created=tx.stage_delivery(run,epoch,token,"explicit",&body)?;
        if !created && tx.staged_delivery(run,epoch,token)?.as_deref()!=Some(&body){return Err(MatterError::Rejected("delivery_conflict"))}
        Ok(json!({"ok":true,"matterId":id,"runId":run,"pending":true,"deduped":!created,"digest":crate::sha256_json(args)}))
        })
    }

    pub(crate) fn submit_worker_delivery(
        &self,
        scope: &str,
        args: &Value,
        epoch: u64,
        fencing_token: Option<i64>,
        auto: bool,
    ) -> Result<Value> {
        if args.get("deliveryContract").is_some() || args.get("delivery_contract").is_some() {
            return Err(MatterError::Rejected("delivery_contract_frozen"));
        }
        let id = required_text(args, "matterId")?;
        let run = required_text(args, "runId")?;
        let operation = required_text(args, "operationId")?;
        validate_key(operation)?;
        let summary = required_text(args, "shortSummary")?;
        validate_text(summary, 1000)?;
        let report_body = required_text(args, "reportBody")?;
        validate_artifact_text(report_body, "reportBody")?;
        let meta = self.meta(id, run);
        let files = MatterFiles::new(&self.home);
        let (receipt, published_event) = self.store.write(scope, |tx| {
            crate::orchestration::workbench::guard_matter(tx,id)?;
            if tx.retired_worker(run,epoch)? {
                return Err(MatterError::Rejected("WORKTREE_FENCED"))
            }
            let mut doc = tx.get(id)?;
            if let Some(token) = fencing_token {
                if !tx.worker_run_lease_is_current(id, run, epoch, token, now_ms())?
                    || meta["epoch"].as_u64() != Some(epoch)
                    || meta["leaseToken"].as_i64() != Some(token)
                    // The dossier path binds runs in the registry, and does not
                    // assign the collaboration bus's single active-run pointer.
                    || doc["activeRunId"].as_str().is_some_and(|active| active != run)
                    || doc["cancelSettling"] == true
                    || matches!(doc["status"].as_str(), Some("cancelled" | "delivered"))
                    || meta["closed"] == true
                {
                    return Err(MatterError::Rejected("LEASE_REQUIRED"));
                }
            } else if meta["epoch"].as_u64().unwrap_or_default() != epoch {
                return Err(MatterError::Rejected("RUN_CLOSED"));
            }
            if let Some(mut receipt) = tx.worker_submission(id, run, epoch)? {
                receipt["deduped"] = json!(true);
                return Ok((receipt, None));
            }
            // Compatibility for runs that were explicitly submitted by an older
            // host before the per-epoch submission receipt was introduced.
            if fencing_token.is_none() && epoch == 0 && tx.has_matter_submission(id, run)? {
                return Ok((json!({"ok":true,"deduped":true,"matterId":id,"runId":run}), None));
            }
            let version = tx.max_artifact_version(id, "report", run)? + 1;
            let written = files.write_run_report(id, run, version as u64, report_body)
                .map_err(file_error)?;
            let report = WrittenArtifact {
                relative_path: format!("runs/{run}/report.v{version}.md"),
                ..written
            };
            let diff = self.collect_diff(&meta);
            let diff_text = serde_json::to_string(&diff).map_err(|_| invalid())?;
            let diff_file = files.write_run_diff(id, run, &diff_text).map_err(file_error)?;
            let diff_version = tx.max_artifact_version(id, "diff", run)? + 1;
            for (kind, written, version) in [
                ("report", &report, version),
                ("diff", &diff_file, diff_version),
            ] {
                tx.register_matter_artifact(MatterArtifactRecord {
                    matter_id: id.to_owned(), kind: kind.to_owned(), run_id: run.to_owned(),
                    version, relative_path: written.relative_path.clone(),
                    sha256: written.sha256.clone(), bytes: written.bytes as i64, created_at: now(),
                })?;
            }
            let diff_summary = json!({
                "diffStatus": diff.diff_status, "filesChanged": diff.files_changed,
                "insertions": diff.insertions, "deletions": diff.deletions, "truncated":diff.truncated,
                "diffPath":diff_file.relative_path,
            });
            let receipt = json!({
                "ok":true, "deduped":false, "late":false, "matterId":id, "runId":run,
                "lifecycleState":"in_review", "status":"in_progress",
                "reportArtifact":pointer("report", &report), "reportVersion": version,
                "reportSha256":report.sha256,
                "diffArtifact":pointer("diff", &diff_file), "diffSummary":diff_summary,
            });
            let author = if auto { "host" } else { "worker" };
            let event = tx.append_matter_event(id, CollaborationEvent {
                kind:"submission", role:author, author, run_id:Some(run.to_owned()), reply_to:None,
                blocking:false, body:summary,
                payload:json!({
                    "autoSynthesized":auto, "followUpEpoch":epoch,
                    "reportPath":report.relative_path, "diffPath":diff_file.relative_path,
                    "diffSummary":diff_summary, "deliveryReceipt":receipt,
                }),
                artifact_path:Some(report.relative_path.clone()),
                artifact_sha:Some(report.sha256.clone()),
                event_id:&event_id(&crate::sha256_json(&json!([scope,id,run,epoch])), "submit"),
            }.into())?;
            let versions = current_versions(&doc);
            let mut run_doc = match tx.run(id, run, epoch) {
                Ok(run_doc) => run_doc,
                Err(MatterStoreError::NotFound) if fencing_token.is_none() => {
                    let mode = meta["executionMode"].as_str().unwrap_or("write");
                    run_document(mode, "running", "result_ready", run, run)
                }
                Err(error) => return Err(error.into()),
            };
            run_doc["hostStatus"] = json!("result_ready");
            tx.link_run(id, run, epoch, &run_doc)?;
            doc["latestSeq"] = json!(event.seq);
            doc["diffSummary"] = diff_summary;
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            // The supervisor wakes the parent once after verifier settlement.
            Ok((receipt, Some(event)))
        })?;
        if let Some(event) = published_event {
            self.mirror_event(id, &event);
        }
        Ok(receipt)
    }

    pub fn matter_resolve(&self, scope: &str, args: &Value) -> Result<Value> {
        self.matter_resolve_with_fingerprint(scope, args, None, None)
    }

    fn matter_resolve_with_fingerprint(
        &self,
        scope: &str,
        args: &Value,
        fingerprint_override: Option<Value>,
        authority: Option<CleanupAuthority<'_>>,
    ) -> Result<Value> {
        let id = required_text(args, "matterId")?;
        let operation = required_text(args, "operationId")?;
        validate_key(operation)?;
        let outcome = required_text(args, "outcome")?;
        let summary = required_text(args, "summary")?;
        validate_text(summary, MAX_TEXT)?;
        let expected = args["expectedRevision"].as_u64().ok_or_else(invalid)?;
        let cleanup = args["cleanupWorktree"].as_bool().unwrap_or(false);
        let matter_cancel = fingerprint_override.is_some();
        let fingerprint = fingerprint_override
            .unwrap_or_else(|| json!(["resolve", id, expected, outcome, summary, cleanup]));
        if let Some(receipt) = self.replay(scope, operation, &fingerprint)? {
            return Ok(receipt);
        }
        if !matches!(outcome, "done" | "cancelled") {
            return Err(invalid());
        }
        let doc = self.store.read(scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?.get(id)
        })?;
        if doc["revision"].as_u64() != Some(expected) {
            return Err(MatterError::Store(MatterStoreError::RevisionConflict {
                revision: doc["revision"].as_u64().unwrap_or_default(),
                brief_revision: doc["briefRevision"].as_u64().unwrap_or_default(),
            }));
        }
        if outcome == "done" && !self.has_report(scope, id)? {
            return Err(MatterError::Rejected("MATTER_EVIDENCE_REQUIRED"));
        }
        let run_id = self.active_run_id(scope, id)?;
        let delivered = doc["status"] == "delivered" || doc["lifecycleState"] == "done";
        if delivered && !(matter_cancel && cleanup) {
            return Err(MatterError::Rejected("ALREADY_TERMINAL"));
        }
        let already_cancelled = matter_cancel && doc["status"] == "cancelled";
        // Retain the original cancellation and its Run identity for a later cleanup.
        if !already_cancelled && !delivered {
            self.with_doc(scope, id, |tx, doc| {
                if doc["revision"].as_u64() != Some(expected) {
                    return Err(MatterError::Store(MatterStoreError::RevisionConflict {
                        revision: doc["revision"].as_u64().unwrap_or_default(),
                        brief_revision: doc["briefRevision"].as_u64().unwrap_or_default(),
                    }));
                }
                doc.as_object_mut().ok_or_else(invalid)?.remove("waiting");
                doc["needsYou"] = json!(false);
                if !matter_cancel || doc["cancelSettling"] != true {
                    doc["cancelSettling"] = json!(false);
                }
                if outcome == "done" {
                    doc["status"] = json!("delivered");
                    doc["delivery"] = json!({
                        "summary": summary,
                        "deliveredAt": now(),
                        "artifacts": [],
                    });
                } else {
                    doc["status"] = json!("cancelled");
                    doc["cancelReason"] = json!(summary);
                    doc["cancelledRunId"] = json!(run_id);
                    doc.as_object_mut()
                        .ok_or_else(invalid)?
                        .remove("activeRunId");
                    if let Some(active) = run_id.as_deref() {
                        tx.detach_settled_run(id, active)?;
                    }
                }
                Ok(())
            })?;
            if outcome == "cancelled" {
                self.release_active_lease(scope, id, run_id.as_deref());
            }
            self.append_event(
                scope,
                id,
                CollaborationEvent {
                    kind: "resolution",
                    role: "parent_bot",
                    author: "parent",
                    run_id: run_id.clone(),
                    reply_to: None,
                    blocking: false,
                    body: summary,
                    payload: json!({"outcome": outcome}),
                    artifact_path: None,
                    artifact_sha: None,
                    event_id: &event_id(operation, "resolve"),
                },
            )?;
        }
        let cleanup_receipt = if cleanup {
            let unsettled = self.store.read(scope, |read| {
                let read = read.ok_or(MatterStoreError::NotFound)?;
                Ok::<_, MatterStoreError>(
                    read.get(id)?["cancelSettling"] == true || read.has_unsettled_execution(id)?,
                )
            })?;
            let (target, received) = if unsettled {
                (
                    run_id,
                    json!({"cleaned": false, "reason": "worktree_cleanup_not_admitted",
                    "message": "Wait for the Run to settle before retrying cleanup."}),
                )
            } else if matter_cancel {
                let runs = self.cleanup_runs(scope, id, run_id.as_deref(), &doc)?;
                self.cleanup_worktrees(id, scope, runs, authority)
            } else {
                let runs = run_id.iter().map(|id| json!({"runId":id})).collect();
                self.cleanup_worktrees(id, scope, runs, authority)
            };
            if matter_cancel && !delivered && received["reason"] != "already_cleaned" {
                let cleanup_event = self.append_event(
                    scope,
                    id,
                    CollaborationEvent {
                        kind: "progress",
                        role: "host",
                        author: "host",
                        run_id: target,
                        reply_to: None,
                        blocking: false,
                        body: if received["cleaned"] == true {
                            "Managed worktree cleaned."
                        } else {
                            "Worktree cleanup did not remove a directory."
                        },
                        payload: json!({"action":"worktree_cleanup","worktreeCleanup":received}),
                        artifact_path: None,
                        artifact_sha: None,
                        event_id: &event_id(operation, "worktree_cleanup"),
                    },
                )?;
                self.with_doc(scope, id, |_, doc| {
                    doc["latestSeq"] = json!(cleanup_event.seq);
                    doc["worktreeCleanup"] = received.clone();
                    Ok(())
                })?;
            }
            received
        } else {
            json!({"cleaned": false})
        };
        let detail = self.get(scope, id, &DetailPage::default())?;
        let mut receipt = json!({
            "ok": true,
            "deduped": false,
            "matterId": id,
            "lifecycleState": detail["matter"]["lifecycleState"],
            "status": detail["matter"]["status"],
            "revision": detail["matter"]["revision"],
            "worktree": cleanup_receipt,
        });
        if matter_cancel {
            receipt["scope"] = json!("matter");
            if cleanup {
                receipt["worktreeCleanup"] = cleanup_receipt;
            }
        }
        self.remember(scope, operation, &fingerprint, receipt)
    }

    pub fn matter_handoff_run(&self, scope: &str, args: &Value) -> Result<Value> {
        let id = required_text(args, "matterId")?;
        let operation = required_text(args, "operationId")?;
        validate_key(operation)?;
        if args["unknownOutcome"] == true {
            return Err(MatterError::Rejected("RUN_CLOSED"));
        }
        let brief = required_text(args, "brief")?;
        validate_artifact_text(brief, "brief")?;
        let mut fingerprint = json!(["handoff", id, brief]);
        if let Some(value) = args.get("deliveryContract") {
            fingerprint
                .as_array_mut()
                .ok_or_else(invalid)?
                .push(value.clone());
        }
        if let Some(receipt) = self.replay(scope, operation, &fingerprint)? {
            return Ok(receipt);
        }
        let previous = self.active_run_id(scope, id)?;
        let mode = previous
            .as_ref()
            .and_then(|run| {
                self.meta(id, run)["executionMode"]
                    .as_str()
                    .map(str::to_owned)
            })
            .ok_or(MatterError::Rejected("contract_missing"))?;
        let mut delivery = if mode == "write" {
            DeliveryContract::CodePatch
        } else {
            DeliveryContract::ResearchReport
        };
        if let Some(previous) = &previous {
            let mut meta = self.meta(id, previous);
            if let Some(value) = meta.get("deliveryContract") {
                delivery = parse(value.clone())?;
            }
            if args
                .get("deliveryContract")
                .is_some_and(|v| *v != json!(delivery))
            {
                return Err(MatterError::Rejected("delivery_contract_frozen"));
            }

            if meta["unknownOutcome"] == true {
                return Err(MatterError::Rejected("RUN_CLOSED"));
            }
            meta["closed"] = json!(true);
            MatterFiles::new(&self.home)
                .write_run_meta(id, previous, &meta.to_string())
                .map_err(file_error)?;
            self.release_active_lease(scope, id, Some(previous));
        }
        let run_id = format!("h{}", &crate::sha256_hex(operation.as_bytes())[..20]);
        let session_id = run_id.clone();
        let files = MatterFiles::new(&self.home);
        let written = files
            .write_run_brief(id, &run_id, brief)
            .map_err(file_error)?;
        self.register(scope, id, "run_brief", &run_id, 1, &written)?;
        let spec = self.artifact(scope, id, "spec");
        let report = self.artifact(scope, id, "report");
        let diff = self.artifact(scope, id, "diff");
        let pack = json!({
            "spec": spec,
            "report": report,
            "diff": diff,
            "runBrief": pointer("run_brief", &written),
        });
        let encoded = serde_json::to_string(&pack).map_err(|_| invalid())?;
        if encoded.len() > HANDOFF_PACK_LIMIT {
            return Err(MatterError::ArtifactTooLarge {
                field: "handoff",
                bytes: encoded.len() as u64,
                limit: HANDOFF_PACK_LIMIT as u64,
            });
        }
        let mut meta = json!({
            "runId": run_id,
            "sessionId": session_id,
            "epoch": 0,
            "executionMode": mode,"deliveryContract":delivery,
            "closed": false,
            "unknownOutcome": false,
            "externalSessionAlive": false,
            "previousRunId": previous,
        });
        files
            .write_run_meta(id, &run_id, &meta.to_string())
            .map_err(file_error)?;
        self.with_doc(scope, id, |tx, doc| {
            activate_run(doc, &run_id)?;
            tx.link_run(
                id,
                &session_id,
                0,
                &run_document(&mode, "running", "running", &session_id, &run_id),
            )?;
            Ok(())
        })?;
        self.append_event(
            scope,
            id,
            CollaborationEvent {
                kind: "handoff_run",
                role: "host",
                author: "host",
                run_id: Some(run_id.clone()),
                reply_to: None,
                blocking: false,
                body: "Run handoff recorded.",
                payload: json!({"pack": pack, "bytes": encoded.len()}),
                artifact_path: Some(written.relative_path.clone()),
                artifact_sha: Some(written.sha256.clone()),
                event_id: &event_id(operation, "handoff"),
            },
        )?;
        let lease = self.store.acquire_run_lease(scope, id, &run_id, now_ms())?;
        meta["leaseToken"] = json!(lease.fencing_token);
        files
            .write_run_meta(id, &run_id, &meta.to_string())
            .map_err(file_error)?;
        let detail = self.get(scope, id, &DetailPage::default())?;
        self.remember(
            scope,
            operation,
            &fingerprint,
            json!({
                "ok": true,
                "deduped": false,
                "matterId": id,
                "runId": run_id,
                "previousRunId": previous,
                "leaseToken": lease.fencing_token,
                "handoff": pack,
                "handoffBytes": encoded.len(),
                "lifecycleState": detail["matter"]["lifecycleState"],
                "waitingOn": detail["matter"]["waitingOn"],
            }),
        )
    }

    pub fn read_collaboration_artifact(
        &self,
        scope: &str,
        id: &str,
        relative: &str,
        offset: u64,
        max_bytes: u64,
    ) -> Result<Value> {
        validate_key(id)?;
        let relative = self.resolve_artifact_path(scope, id, relative)?;
        if !artifact_path_allowed(&relative) {
            return Err(invalid());
        }
        let max_bytes = max_bytes.clamp(1, peer_store::MAX_MATTER_ARTIFACT_BYTES);
        let slice = MatterFiles::new(&self.home)
            .read_artifact_slice(id, &relative, offset, max_bytes)
            .map_err(file_error)?;
        let text = String::from_utf8(slice.bytes.clone()).ok();
        let sha = self
            .store
            .latest_matter_artifacts(scope, id)
            .unwrap_or_default()
            .into_iter()
            .find(|row| row.relative_path == relative)
            .map(|row| row.sha256);
        Ok(json!({
            "ok": true,
            "version": VERSION,
            "matterId": id,
            "relativePath": relative,
            "offset": slice.offset,
            "totalBytes": slice.total_bytes,
            "sha256": sha,
            "text": text,
            "truncated": slice.offset + slice.bytes.len() as u64 != slice.total_bytes,
        }))
    }

    pub fn collaboration_events(
        &self,
        scope: &str,
        id: &str,
        after_seq: i64,
        limit: u32,
    ) -> Result<Value> {
        validate_key(id)?;
        let rows = self.store.list_matter_events(scope, id, after_seq, limit)?;
        let latest = self.store.latest_matter_event_seq(scope, id).unwrap_or(0);
        let detail = self.get(scope, id, &DetailPage::default()).ok();
        Ok(json!({
            "ok": true,
            "version": VERSION,
            "matterId": id,
            "latestSeq": latest,
            "lifecycleState": detail.as_ref().map(|row| row["matter"]["lifecycleState"].clone()).unwrap_or(Value::Null),
            "events": rows.iter().map(event_json).collect::<Vec<_>>(),
        }))
    }

    pub fn request_revision(&self, scope: &str, args: &Value) -> Result<Value> {
        self.finish_revision(scope, args, None)
    }

    pub fn request_revision_with_supervisor(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        args: &Value,
        holds_lease: bool,
    ) -> Result<Value> {
        self.finish_revision(scope, args, Some((supervisor, holds_lease)))
    }

    fn finish_revision(
        &self,
        scope: &str,
        args: &Value,
        supervisor: Option<(&crate::SessionSupervisor, bool)>,
    ) -> Result<Value> {
        let mut args = args.clone();
        args["kind"] = json!("revision_request");
        args["authorRole"] = json!("owner");
        if args["body"].is_null() {
            return Err(invalid());
        }
        let value = self.matter_post(scope, &args, "owner")?;
        if !value["deduped"].as_bool().unwrap_or(false)
            && let Some((supervisor, holds_lease)) = supervisor
        {
            self.deliver_run_message(
                supervisor,
                scope,
                required_text(&value, "matterId")?,
                required_text(&value, "eventId")?,
                holds_lease,
            )?;
        }
        Ok(value)
    }

    fn dispatch_request<'a>(&self, args: &'a Value) -> Result<DispatchRequest<'a>> {
        let operation_id = required_text(args, "operationId")?;
        validate_key(operation_id)?;
        let title = required_text(args, "title")?;
        let goal = required_text(args, "goal")?;
        validate_text(title, 240)?;
        validate_text(goal, MAX_TEXT)?;
        let constraints = args["constraints"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if constraints.len() > 16 {
            return Err(invalid());
        }
        for constraint in &constraints {
            validate_text(constraint, 1000)?;
        }
        let done_means = args["doneMeans"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .or_else(|| args["doneMeans"].as_str().map(str::to_owned))
            .ok_or_else(invalid)?;
        validate_text(&done_means, 1000)?;
        let spec_body = required_text(args, "specBody")?;
        validate_artifact_text(spec_body, "specBody")?;
        let workspace_mode_explicit = match args.get("workspaceMode") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let mode = value.as_str().ok_or_else(invalid)?;
                if !matches!(
                    mode,
                    "worktree" | "git_worktree" | "in_place" | "shared_workspace" | "read_only"
                ) {
                    return Err(invalid());
                }
                Some(mode)
            }
        };
        let workspace_mode = workspace_mode_explicit.unwrap_or("worktree");
        let task_kind = match args.get("taskKind") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let raw = value.as_str().ok_or_else(invalid)?;
                Some(contract::TaskKind::parse_compat(raw).ok_or_else(invalid)?)
            }
        };
        let access_mode = match args.get("accessMode") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                serde_json::from_value::<contract::AccessMode>(value.clone())
                    .map_err(|_| invalid())?,
            ),
        };
        let workspace_binding = match args.get("workspaceBinding") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                serde_json::from_value::<contract::WorkspaceBinding>(value.clone())
                    .map_err(|_| invalid())?,
            ),
        };
        if let Some(instruction) = args["instruction"].as_str() {
            validate_artifact_text(instruction, "instruction")?;
        }
        let target_repo = match args.get("targetRepo") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_str().ok_or_else(invalid)?),
        };
        Ok(DispatchRequest {
            operation_id,
            title,
            goal,
            constraints,
            done_means,
            spec_body,
            instruction: args["instruction"].as_str(),
            workspace_mode,
            workspace_mode_explicit,
            task_kind,
            access_mode,
            workspace_binding,
            target_repo,
            base_ref: args["baseRef"].as_str(),
            base_sha: args["baseSha"].as_str(),
        })
    }

    fn spill_detail(
        &self,
        tx: &MatterWrite<'_>,
        matter_id: &str,
        operation: &str,
        args: &Value,
    ) -> Result<(Option<String>, Option<String>)> {
        let Some(detail) = args["detailMarkdown"].as_str() else {
            return Ok((None, None));
        };
        if detail.len() <= 1000 {
            validate_artifact_text(detail, "detailMarkdown")?;
            return Ok((None, None));
        }
        validate_artifact_text(detail, "detailMarkdown")?;
        let attachment = format!("d{}", &crate::sha256_hex(operation.as_bytes())[..20]);
        let written = MatterFiles::new(&self.home)
            .write_context_file(matter_id, &attachment, detail)
            .map_err(file_error)?;
        tx.register_matter_artifact(MatterArtifactRecord {
            matter_id: matter_id.to_owned(),
            kind: "context".to_owned(),
            run_id: String::new(),
            version: 1,
            relative_path: written.relative_path.clone(),
            sha256: written.sha256.clone(),
            bytes: written.bytes as i64,
            created_at: now(),
        })?;
        Ok((Some(written.relative_path), Some(written.sha256)))
    }

    fn collect_diff(&self, meta: &Value) -> crate::worktree::StructuredWorktreeDiff {
        let Some(path) = meta["worktree"].as_str() else {
            return crate::worktree::StructuredWorktreeDiff::unavailable("", "no_worktree");
        };
        let base = meta["baseSha"].as_str().unwrap_or("");
        GoalWorktreeAdapter::new(&self.home, None).collect_structured_diff(Path::new(path), base)
    }

    fn cleanup_runs(
        &self,
        scope: &str,
        matter_id: &str,
        active_run: Option<&str>,
        doc: &Value,
    ) -> Result<Vec<Value>> {
        Ok(self.store.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            let legacy = if doc["cancelledRunId"].is_null() {
                read.last_cancelled_run(matter_id)?
            } else {
                None
            };
            let preferred = [
                active_run,
                doc["cancelCleanupRunId"].as_str(),
                doc["cancelledRunId"].as_str().or(legacy.as_deref()),
            ];
            let mut runs = Vec::new();
            for id in preferred.into_iter().flatten() {
                let meta = self.meta(matter_id, id);
                let legacy_session = (meta["runId"].as_str() == Some(id))
                    .then(|| meta["sessionId"].as_str())
                    .flatten();
                let row = read.run_by_identity(matter_id, id, legacy_session)?;
                runs.push(row.unwrap_or_else(|| json!({"runId":id})));
            }
            const PAGE_SIZE: u32 = 100;
            for offset in (0..).step_by(PAGE_SIZE as usize) {
                let page = read.runs(matter_id, offset, PAGE_SIZE, false)?;
                let last_page = page.len() < PAGE_SIZE as usize;
                runs.extend(page);
                if last_page {
                    break;
                }
            }
            Ok::<_, MatterStoreError>(runs)
        })?)
    }

    fn cleanup_worktrees(
        &self,
        matter_id: &str,
        scope: &str,
        runs: Vec<Value>,
        authority: Option<CleanupAuthority<'_>>,
    ) -> (Option<String>, Value) {
        if runs.is_empty() {
            return (None, json!({"cleaned":false, "reason":"no_run"}));
        }
        let Some(authority) = authority else {
            return (
                None,
                json!({"cleaned":false, "reason":"UNSAFE_WORKTREE_PATH",
                "message":"A verified supervisor worktree binding is required for cleanup."}),
            );
        };
        let mut seen = HashSet::new();
        let mut targets = Vec::new();
        for run in runs {
            let Some(run_id) = run["runId"].as_str().or(run["sessionId"].as_str()) else {
                continue;
            };
            let meta = self.meta(matter_id, run_id);
            let session = run["sessionId"]
                .as_str()
                .or(meta["sessionId"].as_str())
                .unwrap_or(run_id);
            if !seen.insert(session.to_owned()) {
                continue;
            }
            let identity = run["worktreeIdentity"]
                .as_str()
                .or(meta["worktreeIdentity"].as_str());
            let receipt = match authority.supervisor.cleanup_matter_worktree(
                scope,
                session,
                matter_id,
                authority.holds_lease,
                authority.retire_branch,
                identity,
            ) {
                Ok(Some(cleanup)) => {
                    let mut receipt =
                        json!({"cleaned":true, "forced":authority.retire_branch == Some(true)});
                    if cleanup["alreadyCleaned"] == true {
                        receipt["reason"] = json!("already_cleaned");
                    }
                    for key in ["branch", "branchDeleted", "branchReason"] {
                        if let Some(value) = cleanup.get(key) {
                            receipt[key] = value.clone();
                        }
                    }
                    receipt
                }
                Ok(None) => continue,
                Err(error) if error.code == "worktree_cleanup_dirty" => json!({
                    "cleaned": false,
                    "reason": "dirty_worktree",
                    "message": "The worktree has uncommitted changes and was kept. After explicit user confirmation to discard them, retry matter_cancel with a new operation_id, cleanup_worktree: true (cleanupWorktree: true in the native tool), and force: true.",
                }),
                Err(error) => {
                    let message = match error.code {
                        _ if error.detail != error.code => error.detail.as_str(),
                        "worktree_cleanup_reconciliation_required" => {
                            "The host could not verify that the Run and its Git effects have settled. Reconcile the outstanding execution or Git operation before retrying cleanup."
                        }
                        "worktree_cleanup_not_admitted" => {
                            "Wait for the Run to settle before retrying cleanup."
                        }
                        "worktree_resource_busy" => {
                            "A host resource claim or another Git operation blocks cleanup. Retry after it settles."
                        }
                        "UNSAFE_WORKTREE_PATH"
                        | "worktree_identity_mismatch"
                        | "ISOLATION_BLOCKED" => {
                            "The host could not verify the managed worktree path or its Git binding. Review the worktree identity before retrying."
                        }
                        "LEASE_REQUIRED" => {
                            "Cleanup requires the current project lease. Retry on the host that holds it."
                        }
                        _ => {
                            "The host could not complete managed worktree cleanup. Check the reported reason before retrying."
                        }
                    };
                    json!({"cleaned":false, "reason":error.code, "message":message})
                }
            };
            let dirty = receipt["reason"] == "dirty_worktree";
            targets.push((run_id.to_owned(), session.to_owned(), receipt));
            if dirty {
                break;
            }
        }
        let primary = targets
            .iter()
            .find(|(_, _, receipt)| receipt["reason"] == "dirty_worktree")
            .or_else(|| {
                targets
                    .iter()
                    .find(|(_, _, receipt)| receipt["cleaned"] == false)
            })
            .or_else(|| {
                targets
                    .iter()
                    .find(|(_, _, receipt)| receipt["reason"] != "already_cleaned")
            })
            .or_else(|| targets.first());
        let Some((run, _, receipt)) = primary else {
            return (None, json!({"cleaned":false, "reason":"no_worktree"}));
        };
        let mut receipt = receipt.clone();
        if targets.len() > 1 {
            receipt["targets"] = json!(
                targets
                    .iter()
                    .map(|(run, session, receipt)| {
                        let mut receipt = receipt.clone();
                        receipt["runId"] = json!(run);
                        receipt["sessionId"] = json!(session);
                        receipt
                    })
                    .collect::<Vec<_>>()
            );
        }
        (Some(run.clone()), receipt)
    }

    fn has_report(&self, scope: &str, id: &str) -> Result<bool> {
        Ok(self.artifact(scope, id, "report").is_some())
    }

    fn artifact(&self, scope: &str, id: &str, kind: &str) -> Option<Value> {
        let rows = self.store.latest_matter_artifacts(scope, id).ok()?;
        rows.into_iter()
            .filter(|row| row.kind == kind)
            .max_by_key(|row| row.version)
            .map(|row| {
                json!({
                    "kind": row.kind,
                    "relativePath": row.relative_path,
                    "sha256": row.sha256,
                    "bytes": row.bytes,
                })
            })
    }

    fn resolve_artifact_path(&self, scope: &str, id: &str, relative: &str) -> Result<String> {
        let alias = match relative {
            "report" | "report.md" => Some("report"),
            "diff" | "diff.json" => Some("diff"),
            "run-brief" | "run-brief.md" => Some("run_brief"),
            "spec" | "spec.md" => Some("spec"),
            _ => None,
        };
        if artifact_path_allowed(relative) {
            let files = MatterFiles::new(&self.home);
            if files.read_artifact_slice(id, relative, 0, 1).is_ok() {
                return Ok(relative.to_owned());
            }
        }
        if let Some(kind) = alias
            && let Some(path) = self
                .artifact(scope, id, kind)
                .and_then(|row| row["relativePath"].as_str().map(str::to_owned))
        {
            return Ok(path);
        }
        if artifact_path_allowed(relative) {
            return Ok(relative.to_owned());
        }
        Err(invalid())
    }

    fn active_run_id(&self, scope: &str, id: &str) -> Result<Option<String>> {
        let doc = self.store.read(scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?.get(id)
        })?;
        Ok(doc["activeRunId"].as_str().map(str::to_owned))
    }

    pub(super) fn meta(&self, matter_id: &str, run_id: &str) -> Value {
        let relative = format!("runs/{run_id}/meta.json");
        let Ok(slice) = MatterFiles::new(&self.home).read_artifact_slice(
            matter_id,
            &relative,
            0,
            peer_store::MAX_MATTER_ARTIFACT_BYTES,
        ) else {
            return json!({});
        };
        serde_json::from_slice(&slice.bytes).unwrap_or_else(|_| json!({}))
    }

    fn run_closed(&self, matter_id: &str, run_id: &str) -> bool {
        self.meta(matter_id, run_id)["closed"] == true
    }

    fn release_active_lease(&self, scope: &str, matter_id: &str, run_id: Option<&str>) {
        let Some(run_id) = run_id else {
            return;
        };
        let token = self.meta(matter_id, run_id)["leaseToken"].as_i64();
        if let Some(token) = token {
            let _ = self.store.release_run_lease(scope, run_id, token, now_ms());
        }
    }

    fn register(
        &self,
        scope: &str,
        matter_id: &str,
        kind: &str,
        run_id: &str,
        version: i64,
        written: &WrittenArtifact,
    ) -> Result<()> {
        self.store
            .register_matter_artifact(
                scope,
                MatterArtifactRecord {
                    matter_id: matter_id.to_owned(),
                    kind: kind.to_owned(),
                    run_id: run_id.to_owned(),
                    version,
                    relative_path: written.relative_path.clone(),
                    sha256: written.sha256.clone(),
                    bytes: i64::try_from(written.bytes).unwrap_or(i64::MAX),
                    created_at: now(),
                },
            )
            .map(|_| ())
            .map_err(MatterError::from)
    }

    fn append_event(
        &self,
        scope: &str,
        matter_id: &str,
        event: CollaborationEvent<'_>,
    ) -> Result<MatterEventRow> {
        if let Some(existing) = self.find_event(scope, matter_id, event.event_id)? {
            return Ok(existing);
        }
        let row = self
            .store
            .append_matter_event(scope, matter_id, event.into())?;
        self.mirror_event(matter_id, &row);
        Ok(row)
    }

    pub(super) fn mirror_event(&self, matter_id: &str, row: &MatterEventRow) {
        let line = serde_json::to_string(&event_json(row)).unwrap_or_default();
        if !line.is_empty() && !line.contains('\n') {
            let _ = MatterFiles::new(&self.home).append_thread_mirror(matter_id, &line);
        }
    }

    fn find_event(
        &self,
        scope: &str,
        matter_id: &str,
        event_id: &str,
    ) -> Result<Option<MatterEventRow>> {
        self.read(scope, |read| {
            Ok(read
                .ok_or(MatterStoreError::NotFound)?
                .matter_event(matter_id, event_id)?)
        })
    }

    fn target_run_is_stale(
        &self,
        read: &MatterRead<'_>,
        doc: &Value,
        target: &MatterEventRow,
    ) -> Result<bool> {
        let Some(run) = target.run_id.as_deref() else {
            return Ok(false);
        };
        Ok(doc["activeRunId"].as_str() != Some(run)
            || matches!(doc["status"].as_str(), Some("cancelled" | "delivered"))
            || self.run_closed(&target.matter_id, run)
            || read.run_event_superseded(&target.matter_id, target.seq)?
            || read
                .run_by_identity(&target.matter_id, run, None)?
                .is_some_and(|fact| {
                    matches!(
                        fact["hostStatus"].as_str(),
                        Some("failed" | "cancelled" | "superseded")
                    )
                }))
    }

    fn with_doc(
        &self,
        scope: &str,
        id: &str,
        change: impl FnOnce(&peer_store::matter::MatterWrite<'_>, &mut Value) -> Result<()>,
    ) -> Result<()> {
        self.store.write(scope, |tx| {
            let mut doc = tx.get(id)?;
            let versions = current_versions(&doc);
            change(tx, &mut doc)?;
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            Ok(())
        })
    }

    fn replay(&self, scope: &str, operation: &str, request: &Value) -> Result<Option<Value>> {
        let found = self.store.read(scope, |read| match read {
            Some(read) => read.replay(operation, request),
            None => Ok(None),
        })?;
        Ok(found.map(|commit| {
            let mut receipt = commit.receipt;
            receipt["deduped"] = json!(true);
            receipt
        }))
    }

    fn remember(
        &self,
        scope: &str,
        operation: &str,
        request: &Value,
        receipt: Value,
    ) -> Result<Value> {
        let commit = self
            .store
            .mutate(scope, operation, request, |_| Ok::<_, MatterError>(receipt))?;
        let mut receipt = commit.receipt;
        if commit.replay {
            receipt["deduped"] = json!(true);
        }
        Ok(receipt)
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
    fn note_parent_attention(
        &self,
        scope: &str,
        id: &str,
        wake_kind: &str,
        run_id: &str,
        event_id: &str,
    ) -> Result<()> {
        if wake_kind == "matter_progress" {
            return Ok(());
        }
        let operation = format!("wake-{event_id}");
        self.store.write(scope, |tx| {
            let doc = tx.get(id)?;
            let op = Operation {
                scope,
                id: &operation,
                actor: Actor::Host,
                memory_refs: &[],
            };
            let activity = op.record(
                tx,
                &doc,
                "status_changed",
                "",
                json!({"wakeKind": wake_kind, "runId": run_id}),
            )?;
            tx.notify_task(
                id,
                &activity.activity_id,
                &json!({"sessionId": run_id, "wakeKind": wake_kind}),
            )?;
            Ok(())
        })
    }

    pub fn dispatch_supervised(
        &self,
        supervisor: &crate::SessionSupervisor,
        turn: &LiveDispatch<'_>,
        args: &Value,
    ) -> Result<Value> {
        self.dispatch_in_turn(supervisor, turn, args, turn.conversation_id)
    }

    pub(crate) fn dispatch_in_turn(
        &self,
        supervisor: &crate::SessionSupervisor,
        turn: &LiveDispatch<'_>,
        args: &Value,
        turn_id: &str,
    ) -> Result<Value> {
        if !turn.holds_lease {
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        if turn.conversation_id.is_empty() || turn.workspace.as_os_str().is_empty() {
            return Err(invalid());
        }
        let request = self.dispatch_request(args)?;
        let raw_isolation = match args.get("isolation") {
            None | Some(Value::Null) => None,
            Some(value) => match value.as_str() {
                Some(
                    s @ ("auto" | "none" | "in_place" | "shared_workspace" | "read_only"
                    | "worktree" | "git_worktree"),
                ) => Some(s),
                _ => return Err(invalid()),
            },
        };
        let delivery: Option<DeliveryContract> = args
            .get("deliveryContract")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| invalid())?;
        if request.access_mode == Some(contract::AccessMode::WorkspaceWrite)
            && (request.workspace_mode_explicit == Some("read_only")
                || raw_isolation == Some("read_only"))
        {
            return Err(invalid());
        }
        let access_mode = if let Some(mode) = request.access_mode {
            mode
        } else if request.workspace_mode_explicit == Some("read_only")
            || raw_isolation == Some("read_only")
        {
            contract::AccessMode::ReadOnly
        } else if request.workspace_mode_explicit.is_some() {
            contract::AccessMode::WorkspaceWrite
        } else if delivery == Some(DeliveryContract::ResearchReport) {
            contract::AccessMode::ReadOnly
        } else {
            contract::AccessMode::WorkspaceWrite
        };
        let read_only = access_mode == contract::AccessMode::ReadOnly;
        let explicit_binding = match (
            request.workspace_binding,
            raw_isolation,
            request.workspace_mode_explicit,
        ) {
            (Some(contract::WorkspaceBinding::InPlace), _, _) => Some("none"),
            (Some(contract::WorkspaceBinding::GitWorktree), _, _) => Some("worktree"),
            (None, Some("none" | "in_place" | "shared_workspace" | "read_only"), _) => Some("none"),
            (None, Some("worktree" | "git_worktree"), _) => Some("worktree"),
            (None, None | Some("auto"), Some("in_place" | "shared_workspace" | "read_only")) => {
                Some("none")
            }
            (None, None | Some("auto"), Some("git_worktree")) => Some("worktree"),
            _ => None,
        };
        let is_global_sandbox = turn
            .workspace
            .canonicalize()
            .ok()
            .is_some_and(|root| crate::global_bot::non_git_sandbox(&self.home, &root));
        let isolation = match explicit_binding {
            Some("none") => "none",
            Some("worktree") => "worktree",
            _ => {
                if read_only
                    || is_global_sandbox
                    || (matches!(
                        request.task_kind,
                        Some(
                            contract::TaskKind::General
                                | contract::TaskKind::Ops
                                | contract::TaskKind::Research
                        )
                    ) && request.target_repo.is_none()
                        && request.base_ref.is_none())
                {
                    "none"
                } else {
                    "auto"
                }
            }
        };
        let mut runtime_spec = match args.get("runtimeSpec").filter(|value| !value.is_null()) {
            Some(value) => Some(
                serde_json::from_value::<peer_protocol::runtime_harness::WorkerRuntimeSpec>(
                    value.clone(),
                )
                .map_err(|_| invalid())?,
            ),
            None => None,
        };
        let required: Vec<String> = match args.get("requiredCapabilities") {
            None => Vec::new(),
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| invalid())?,
        };
        if required.len() > 24 {
            return Err(invalid());
        }
        let mut fingerprint = json!({
            "parallel_split":args["parallel_split"],"subgoalId":args["subgoalId"],"title": request.title,
            "goal": request.goal,
            "constraints": request.constraints,
            "doneMeans": request.done_means,
            "specBody": request.spec_body,
            "instruction": request.instruction,
            "workspaceMode": request.workspace_mode,
            "targetRepo": request.target_repo,
            "baseRef": request.base_ref,
            "baseSha": request.base_sha,
            "isolation": args["isolation"].as_str().unwrap_or("auto"),
            "runtimeSpec": args.get("runtimeSpec").cloned().unwrap_or(Value::Null),
        });
        if let Some(id) = args.get("profile") {
            fingerprint["profile"] = id.clone();
        }
        if let Some(value) = delivery {
            fingerprint["deliveryContract"] = json!(value);
        }
        if let Some(value) = request.task_kind {
            fingerprint["taskKind"] = json!(value);
        }
        if let Some(value) = request.access_mode {
            fingerprint["accessMode"] = json!(value);
        }
        if let Some(value) = request.workspace_binding {
            fingerprint["workspaceBinding"] = json!(value);
        }
        if !required.is_empty() {
            fingerprint["requiredCapabilities"] = json!(required);
        }
        if let Some(mut receipt) = self.replay(turn.scope, request.operation_id, &fingerprint)? {
            let plan = receipt["runId"]
                .as_str()
                .and_then(|run| supervisor.find_plan_by_session(turn.scope, run));
            if isolation == "worktree"
                || plan
                    .as_ref()
                    .is_some_and(|plan| plan["deliveryBinding"]["requestedIsolation"] == "worktree")
            {
                require_worktree_receipt(&mut receipt, plan.as_ref());
            }
            return Ok(receipt);
        }
        if isolation == "none" && delivery == Some(DeliveryContract::CodePatch) {
            return Err(MatterError::Rejected(
                "delivery_requires_authorized_worktree",
            ));
        }
        if !read_only && delivery == Some(DeliveryContract::ResearchReport) {
            return Err(MatterError::Rejected("research_report_requires_read_only"));
        }
        supervisor
            .check_delegation_capabilities(read_only, &required)
            .map_err(MatterError::RuntimeRejected)?;
        let roster =
            crate::subagent_roster::select(&self.home, turn.scope, args, &mut runtime_spec)
                .map_err(MatterError::RuntimeRejected)?;
        let worktree_target = supervisor
            .admit_matter_dispatch(
                (turn.scope, turn.workspace),
                isolation,
                read_only,
                (request.target_repo, request.base_ref),
                runtime_spec.as_ref(),
            )
            .map_err(MatterError::RuntimeRejected)?;
        let expects_worktree = worktree_target.is_some();
        let workspace_binding = if expects_worktree {
            contract::WorkspaceBinding::GitWorktree
        } else {
            contract::WorkspaceBinding::InPlace
        };
        let effective_task_kind = request.task_kind.unwrap_or(if read_only {
            contract::TaskKind::Research
        } else if expects_worktree {
            contract::TaskKind::Code
        } else {
            contract::TaskKind::General
        });
        let effective_delivery = delivery.unwrap_or(if read_only {
            DeliveryContract::ResearchReport
        } else if !expects_worktree
            || matches!(
                effective_task_kind,
                contract::TaskKind::General | contract::TaskKind::Ops
            )
        {
            DeliveryContract::ConditionalFix
        } else {
            DeliveryContract::CodePatch
        });
        let mut root = ExecutionContract::root_orthogonal(
            effective_task_kind,
            access_mode,
            workspace_binding,
            effective_delivery,
            request.operation_id,
        )?;
        root.validate_delivery(expects_worktree)?;
        root.capability_ceiling.extend(required.iter().cloned());
        let contract = build_contract(None, ContractRequest::Dispatch(root), turn.holds_lease)?;
        let key = crate::sha256_json(&json!([
            turn_id,
            turn.anchors.first(),
            worktree_target
                .as_deref()
                .or(request.target_repo)
                .unwrap_or("<none>"),
            contract.get().kind,
            contract.get().delivery(),
            args["subgoalId"].as_str(),
            (args["parallel_split"] == true || turn.anchors.is_empty())
                .then_some(request.operation_id)
        ]));
        if let Some(mut existing) = self.store.write(turn.scope, |tx| {
            tx.reserve_dispatch(
                &key,
                request.operation_id,
                &crate::sha256_json(&fingerprint),
            )
        })? {
            existing["deduped"] = json!(true);
            existing["code"] = json!("active_dispatch");
            existing["reason"] = json!("active_dispatch");
            existing["actionableHint"] = json!(
                "An active dispatch slot already exists for this turn and target. To launch another independent read-only investigation in the same turn, pass parallel_split=true or a distinct subgoalId."
            );
            if existing["pending"] == true {
                existing["ok"] = json!(true);
                return Ok(existing);
            }
            return self.remember(turn.scope, request.operation_id, &fingerprint, existing);
        }
        let created = self.create_user(
            turn.scope,
            &create_operation(request.operation_id),
            Brief {
                title: request.title.to_owned(),
                goal: request.goal.to_owned(),
                constraints: request.constraints.clone(),
                done_means: DoneMeans::Text(request.done_means.clone()),
            },
        )?;
        let matter_id = created.receipt["matterId"]
            .as_str()
            .ok_or_else(invalid)?
            .to_owned();
        let files = MatterFiles::new(&self.home);
        let written = files
            .write_spec(
                &matter_id,
                1,
                &render_spec(&request, contract.get().delivery()),
            )
            .map_err(file_error)?;
        self.register(turn.scope, &matter_id, "spec", "", 1, &written)?;
        let doc = self.store.read(turn.scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?.get(&matter_id)
        })?;
        let criteria = super::execution::criteria_from_brief(&doc)?;
        let execution_mode: &'static str = if read_only {
            "read_only_research"
        } else {
            "write"
        };
        let instruction: String = request
            .instruction
            .unwrap_or("Carry out the Matter goal.")
            .chars()
            .take(500)
            .collect();
        let absolute = files.managed_path(&matter_id, &written.relative_path).ok();
        let brief = super::spec_files::specification_brief(
            &format!(
                "deliveryContract={}\n{instruction}",
                json!(contract.get().delivery())
            ),
            &written.relative_path,
            &written.sha256,
            absolute.as_deref(),
        );
        let anchors = if turn.anchors.is_empty() {
            vec![request.operation_id.to_owned()]
        } else {
            turn.anchors.to_vec()
        };
        let summary = supervisor
            .spawn_matter_session(
                crate::SpawnSessionRequest {
                    workspace_id: turn.scope.to_owned(),
                    workspace_path: turn.workspace.to_owned(),
                    parent_conversation_id: turn.conversation_id.to_owned(),
                    anchor_message_ids: anchors,
                    input_id: request.operation_id.to_owned(),
                    surface: supervisor.surface_str().to_owned(),
                    title: request.title.chars().take(60).collect(),
                    brief,
                    kind: contract.get().kind.clone(),
                    read_only: execution_mode != "write",
                    resource_tags: Vec::new(),
                    required_capabilities: required,
                    success_criteria: criteria,
                    priority: "normal".to_owned(),
                    depends_on: Vec::new(),
                    supersedes: None,
                    objective_id: None,
                    isolation: if expects_worktree {
                        if isolation == "auto" {
                            "auto"
                        } else {
                            "worktree"
                        }
                    } else {
                        "none"
                    }
                    .to_owned(),
                    target_repo: worktree_target.or_else(|| request.target_repo.map(str::to_owned)),
                    base_ref: request.base_ref.map(str::to_owned),
                    runtime_spec,
                    worker_model_selection: Value::Null,
                },
                RunBinding {
                    roster,
                    requested_contract: Some(contract.get().clone()),
                    matter_id: matter_id.clone(),
                    operation_id: request.operation_id.to_owned(),
                    brief_revision: doc["briefRevision"].as_u64().unwrap_or(1),
                    execution_mode,
                    review_commit: None,
                    context_handoff: None,
                    handoff_commit: None,
                },
                args["requireIndependentVerifier"] == true,
                None,
            )
            .map_err(MatterError::RuntimeRejected)?;
        let plan = supervisor
            .find_plan_by_session(turn.scope, &summary.session_id)
            .ok_or(MatterStoreError::NotFound)?;
        let mut receipt = self.record_supervised_run(SupervisedRun {
            activation: None,
            contract: &contract,
            scope: turn.scope,
            matter_id: &matter_id,
            summary: &summary,
            plan: &plan,
            execution_mode,
            operation: request.operation_id,
            spec: &written,
            previous: None,
        })?;
        let worktree_required =
            expects_worktree || plan["deliveryBinding"]["requestedIsolation"] == "worktree";
        if worktree_required {
            require_worktree_receipt(&mut receipt, Some(&plan));
        }
        self.store.write(turn.scope, |tx| {
            tx.finish_dispatch(&key, request.operation_id, &receipt)
        })?;
        self.remember(turn.scope, request.operation_id, &fingerprint, receipt)
    }

    pub(crate) fn deliver_run_message(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        matter_id: &str,
        event_id: &str,
        holds_lease: bool,
    ) -> Result<Option<String>> {
        let delivery = self.read(scope, |read| -> Result<_> {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            let Some(event) = read.matter_event(matter_id, event_id)? else {
                return Ok(None);
            };
            if !matches!(event.kind.as_str(), "reply" | "revision_request") {
                return Ok(None);
            }
            let payload: Value =
                serde_json::from_str(&event.payload_json).map_err(|_| invalid())?;
            let doc = read.get(matter_id)?;
            let Some(run) = event.run_id.as_deref() else {
                return Ok(None);
            };
            // A replay or concurrent handoff must never redirect a persisted
            // message. Recheck the original target for receipts from older hosts.
            if payload["resume"] != true || doc["activeRunId"].as_str() != Some(run) {
                return Ok(None);
            }
            if let Some(reply_to) = &event.reply_to_event_id
                && let Some(target) = read.matter_event(matter_id, reply_to)?
                && self.target_run_is_stale(read, &doc, &target)?
            {
                return Ok(None);
            }
            Ok(Some((event, payload)))
        })?;
        let Some((event, payload)) = delivery else {
            return Ok(None);
        };
        let run_id = event.run_id.ok_or_else(invalid)?;
        let Some(plan) = supervisor.find_plan_by_session(scope, &run_id) else {
            return Ok(None);
        };
        if self.meta(matter_id, &run_id)["deliveredEventId"] == event_id {
            return Ok(None);
        }
        if !holds_lease {
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        let prior = plan["delegationOrigin"]["followUpEpoch"]
            .as_u64()
            .unwrap_or_default();
        let prior_unknown = self.read(scope, |read| {
            let Some(read) = read else {
                return Ok(false);
            };
            match read.run(matter_id, &run_id, prior) {
                Ok(row) => Ok(row["state"] == "unknown"),
                Err(MatterStoreError::NotFound) => Ok(false),
                Err(error) => Err(error.into()),
            }
        })?;
        if prior_unknown || self.meta(matter_id, &run_id)["unknownOutcome"] == true {
            return Err(MatterError::Rejected("RUN_CLOSED"));
        }
        let mut binding =
            RunBinding::from_previous(&plan["delegationOrigin"], &plan["deliveryBinding"])
                .ok_or_else(invalid)?;
        binding.operation_id = format!("followup:{matter_id}:{event_id}");
        let mut text = format!(
            "{}\n\nMatter {matter_id} run {run_id}. Continue in this same run and worktree.",
            event.body
        );
        if let Some(items) = payload["mustFix"].as_array() {
            text.push_str("\nmustFix:\n");
            for item in items.iter().filter_map(Value::as_str) {
                text.push_str("- ");
                text.push_str(item);
                text.push('\n');
            }
        }
        text.push_str(&format!("\neventId: {event_id}\n"));
        let text: String = text.chars().take(7_600).collect();
        let text = format!(
            "{text}\n\nAuthoritative specification: spec.md\nUse the mounted Matter reader for spec.md and report.md if applicable."
        );
        let anchors = vec![matter_id.to_owned()];
        let sender =
            crate::supervisor::SessionMessageSender::from_matter_author_role(&event.author_role);
        let outcome = supervisor
            .message_matter_session(
                crate::MessageSessionRequest {
                    workspace_id: scope,
                    session_id: &run_id,
                    text: &text,
                    intent: "amend",
                    expected_epoch: plan["delegationOrigin"]["followUpEpoch"].as_u64(),
                    anchor_message_ids: anchors,
                    worker_model_selection: None,
                    holds_lease: true,
                },
                binding,
                None,
                sender,
            )
            .map_err(MatterError::RuntimeRejected)?;
        let summary = &outcome.summary;
        let next_session = &summary.session_id;
        let next_epoch = summary.follow_up_epoch.unwrap_or_default();
        if next_session != &run_id || next_epoch != prior {
            let next_plan = supervisor
                .find_plan_by_session(scope, next_session)
                .ok_or(MatterStoreError::NotFound)?;
            self.with_doc(scope, matter_id, |tx, doc| {
                // A follow-up cannot settle the previous execution or manufacture
                // a stop receipt. Both are preconditions of the preparation CAS.
                if tx.run(matter_id, &run_id, prior)?["state"] != "settled" {
                    return Err(MatterError::Rejected("RUN_CLOSED"));
                }
                let reserved = tx.run(matter_id, next_session, next_epoch)?;
                if !next_plan["checkpointRun"].is_string()
                    || reserved["runId"] != next_plan["checkpointRun"]
                    || reserved["planId"] != next_plan["planId"]
                {
                    return Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"));
                }
                if doc["activeRunId"] == reserved["runId"] {
                    activate_run(doc, reserved["runId"].as_str().ok_or_else(invalid)?)?;
                }
                Ok(())
            })?;
        }
        let mut meta = self.meta(matter_id, &run_id);
        meta["deliveredEventId"] = json!(event_id);
        MatterFiles::new(&self.home)
            .write_run_meta(matter_id, &run_id, &meta.to_string())
            .map_err(file_error)?;
        Ok(Some(next_session.clone()))
    }

    pub fn read_isolated_output(
        &self,
        host: &crate::NativeProjectHost,
        scope: &str,
        id: &str,
        run: &str,
        epoch: u64,
    ) -> Result<Value> {
        if !host.holds_lease(scope) || host.data_home() != self.home {
            return Err(MatterError::Rejected("owner_lease_required"));
        }
        let body = self.store.read(scope, |r| {
            r.ok_or(MatterStoreError::NotFound)?
                .isolated_output(id, run, epoch)
        })?;
        Ok(json!({"ok":true,"matterId":id,"runId":run,"epoch":epoch,"body":body}))
    }

    pub fn handoff_supervised(
        &self,
        supervisor: &crate::SessionSupervisor,
        turn: &LiveDispatch<'_>,
        args: &Value,
    ) -> Result<Value> {
        if args.get("upgrade_request").is_some()
            || [
                "executionMode",
                "readOnly",
                "workspaceMode",
                "grantOrigin",
                "execution_mode",
                "read_only",
            ]
            .iter()
            .any(|key| args.get(key).is_some())
        {
            return Err(MatterError::Rejected("independent_approval_required"));
        }
        if let Some(input) = args.get("upgradeToWrite")
            && (args.get("narrow").is_some()
                || args.get("approvalDigest").is_some()
                || !input.as_object().is_some_and(|fields| {
                    fields.iter().all(|(key, value)| {
                        matches!(
                            key.as_str(),
                            "targetRepo" | "baseRef" | "workspaceBinding" | "isolation"
                        ) && value.is_string()
                    })
                }))
        {
            return Err(MatterError::Rejected("invalid_upgrade"));
        }
        self.handoff_inner(supervisor, turn, args, false)
    }

    /// Resolve a Matter UUID or numeric shorthand (`"4"` / `"#4"`) strictly
    /// within `scope`.
    pub fn resolve_matter_id(&self, scope: &str, raw: &str) -> Result<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(invalid());
        }
        let numeric = trimmed
            .strip_prefix('#')
            .unwrap_or(trimmed)
            .parse::<u64>()
            .ok();
        Ok(self.store.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            if let Some(number) = numeric {
                let doc = read.get_by_number(number)?;
                return doc["matterId"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or(MatterStoreError::NotFound);
            }
            let doc = read.get(trimmed)?;
            doc["matterId"]
                .as_str()
                .map(str::to_owned)
                .ok_or(MatterStoreError::NotFound)
        })?)
    }

    fn stop_active_run_if_live(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        matter_id: &str,
        run_id: &str,
        reason: &str,
        holds_lease: bool,
    ) -> bool {
        let mut stopped_live = false;
        if let Some(plan) = supervisor.find_plan_by_session(scope, run_id) {
            let status = crate::supervisor::derive_session_status(&plan);
            if !matches!(status.as_str(), "cancelled" | "accepted" | "superseded")
                && supervisor
                    .cancel_session_by_agent(scope, run_id, reason, holds_lease)
                    .is_ok()
            {
                stopped_live = true;
            }
        }
        let mut meta = self.meta(matter_id, run_id);
        meta["closed"] = json!(true);
        let _ = MatterFiles::new(&self.home).write_run_meta(matter_id, run_id, &meta.to_string());
        self.release_active_lease(scope, matter_id, Some(run_id));
        stopped_live
    }

    pub fn resolve_supervised(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        holds_lease: bool,
        conversation: &str,
        args: &Value,
    ) -> Result<Value> {
        if args["outcome"] == "done" {
            let bound = self.read(scope, |read| match read {
                Some(read) => match read.get(conversation) {
                    Ok(_) => Ok(true),
                    Err(MatterStoreError::NotFound) => Ok(false),
                    Err(error) => Err(error.into()),
                },
                None => Ok(false),
            })?;
            if bound {
                let requested = self.resolve_matter_id(scope, required_text(args, "matterId")?);
                match requested {
                    Ok(id) if id == conversation => {}
                    Ok(_) | Err(MatterError::Store(MatterStoreError::NotFound)) => {
                        return Err(MatterError::Rejected("CROSS_MATTER_FORBIDDEN"));
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        self.resolve_supervised_with_fingerprint(supervisor, scope, holds_lease, args, None, false)
    }

    fn resolve_supervised_with_fingerprint(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        holds_lease: bool,
        args: &Value,
        fingerprint_override: Option<Value>,
        force: bool,
    ) -> Result<Value> {
        let raw_id = required_text(args, "matterId")?;
        let id = self.resolve_matter_id(scope, raw_id)?;
        let mut resolved = args.clone();
        resolved["matterId"] = json!(id);
        if resolved["outcome"] == "done" {
            return self.resolve_reviewed_candidate(supervisor, scope, holds_lease, &id, &resolved);
        }
        if resolved["outcome"].as_str() == Some("cancelled") {
            let operation = required_text(&resolved, "operationId")?;
            validate_key(operation)?;
            let summary = required_text(&resolved, "summary")?;
            validate_text(summary, MAX_TEXT)?;
            let expected = resolved["expectedRevision"].as_u64().ok_or_else(invalid)?;
            let cleanup = resolved["cleanupWorktree"].as_bool().unwrap_or(false);
            let fingerprint = fingerprint_override
                .clone()
                .unwrap_or_else(|| json!(["resolve", id, expected, "cancelled", summary, cleanup]));
            if let Some(receipt) = self.replay(scope, operation, &fingerprint)? {
                return Ok(receipt);
            }
            let doc = self.store.read(scope, |read| {
                read.ok_or(MatterStoreError::NotFound)?.get(&id)
            })?;
            if doc["revision"].as_u64() != Some(expected) {
                return Err(MatterError::Store(MatterStoreError::RevisionConflict {
                    revision: doc["revision"].as_u64().unwrap_or_default(),
                    brief_revision: doc["briefRevision"].as_u64().unwrap_or_default(),
                }));
            }
            if doc["status"] != "delivered"
                && doc["lifecycleState"] != "done"
                && self.store.read(scope, |r| {
                    let tx = r.ok_or(MatterStoreError::NotFound)?;
                    Ok::<_, MatterStoreError>(
                        tx.has_unreconciled_fence(&id)?
                            || tx.runs(&id, 0, 100, true)?.iter().any(|r| {
                                matches!(
                                    r["state"].as_str(),
                                    Some("running" | "waiting" | "unknown" | "stopping")
                                )
                            }),
                    )
                })?
            {
                let op = Operation {
                    scope,
                    id: operation,
                    actor: Actor::Host,
                    memory_refs: &[],
                };
                let commit = self.store.mutate(
                    scope,
                    operation,
                    &fingerprint,
                    |tx| -> Result<_> {
                        let mut doc = tx.get(&id)?;
                        let versions = current_versions(&doc);
                        if versions.revision != expected {
                            return Err(MatterStoreError::RevisionConflict {
                                revision: versions.revision,
                                brief_revision: versions.brief_revision.unwrap_or_default(),
                            }
                            .into());
                        }
                        if doc["cancelSettling"] != true {
                            tx.cancel_pending_notices(&id)?;
                            tx.cancel_blocked_preparations(&id)?;
                            doc["cancelledRunId"] = doc["activeRunId"].clone();
                            doc["cancelReason"] = json!(summary);
                            decision_gate::clear_marker(&mut doc);
                            finalize_cancel(&mut doc)?;
                            doc["cancelSettling"] = json!(true);
                            let activity = op.record(
                                tx,
                                &doc,
                                "status_changed",
                                summary,
                                json!({"cancelSettling":true}),
                            )?;
                            tx.request_stop(&id, &activity.activity_id)?;
                            bump(&mut doc, true);
                            tx.replace(&id, versions, &doc)?;
                        }
                        let mut response = cancel_ack(&doc);
                        response["scope"] = json!("matter");
                        response["lifecycleState"] = json!("cancelled");
                        response["fenced"] = json!(tx.has_unreconciled_fence(&id)?);
                        if cleanup {
                            response["worktreeCleanup"] =
                                json!({"cleaned":false,"reason":"worktree_cleanup_not_admitted"});
                            response["worktree"] = response["worktreeCleanup"].clone();
                        }
                        Ok(response)
                    },
                )?;
                let _ = self.reconcile_controls(supervisor, scope);
                return Ok(commit.receipt);
            }
            if doc["status"] != "delivered"
                && doc["lifecycleState"] != "done"
                && let Some(run_id) = self.active_run_id(scope, &id)?
                && self.stop_active_run_if_live(
                    supervisor,
                    scope,
                    &id,
                    &run_id,
                    summary,
                    holds_lease,
                )
                && self.store.read(scope, |read| {
                    read.ok_or(MatterStoreError::NotFound)?
                        .reservation_cancelled_at(&id, &run_id, expected + 1)
                })?
            {
                resolved["expectedRevision"] = json!(expected + 1);
            }
        }
        let retire_branch = fingerprint_override.as_ref().map(|_| force);
        self.matter_resolve_with_fingerprint(
            scope,
            &resolved,
            fingerprint_override,
            Some(CleanupAuthority {
                supervisor,
                holds_lease,
                retire_branch,
            }),
        )
    }

    pub fn cancel_supervised(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        holds_lease: bool,
        args: &Value,
    ) -> Result<Value> {
        let raw_id = required_text(args, "matterId")?;
        let id = self.resolve_matter_id(scope, raw_id)?;
        let operation = required_text(args, "operationId")?;
        validate_key(operation)?;
        let reason = required_text(args, "reason")?;
        validate_text(reason, MAX_TEXT)?;
        let cancel_scope = args["scope"].as_str().unwrap_or("matter");
        if !matches!(cancel_scope, "matter" | "run_only") {
            return Err(invalid());
        }
        let expected_opt = match args.get("expectedRevision") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_u64().ok_or_else(invalid)?),
        };
        let (cleanup, force) = cancel_cleanup_flags(args)?;
        if force && !holds_lease {
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        if cancel_scope == "run_only" {
            let fingerprint = json!(["cancel-run", id, reason]);
            if let Some(receipt) = self.replay(scope, operation, &fingerprint)? {
                return Ok(receipt);
            }
            let doc = self.store.read(scope, |read| {
                read.ok_or(MatterStoreError::NotFound)?.get(&id)
            })?;
            if let Some(expected) = expected_opt
                && doc["revision"].as_u64() != Some(expected)
            {
                return Err(MatterError::Store(MatterStoreError::RevisionConflict {
                    revision: doc["revision"].as_u64().unwrap_or_default(),
                    brief_revision: doc["briefRevision"].as_u64().unwrap_or_default(),
                }));
            }
            let mut active = self.active_run_id(scope, &id)?;
            if !holds_lease {
                return Err(MatterError::Rejected("LEASE_REQUIRED"));
            }
            let runs = self.store.read(scope, |r| {
                r.ok_or(MatterStoreError::NotFound)?.runs(&id, 0, 2, true)
            })?;
            if active.is_none() {
                if runs.len() > 1 {
                    return Err(MatterError::Rejected("VERSION_CONFLICT"));
                }
                active = runs
                    .first()
                    .and_then(|r| r["sessionId"].as_str())
                    .map(str::to_owned);
            }
            if let Some(run_id) = active.as_deref() {
                let meta = self.meta(&id, run_id);
                let session = meta["sessionId"].as_str().unwrap_or(run_id);
                let plan = supervisor
                    .find_plan_by_session(scope, session)
                    .filter(|p| p["delegationOrigin"]["matterId"] == id)
                    .ok_or(MatterError::Rejected("OUTCOME_UNKNOWN"))?;
                let view = supervisor
                    .worker_view(&plan)
                    .map_err(MatterError::RuntimeRejected)?;
                if meta["epoch"]
                    .as_u64()
                    .is_some_and(|e| view["followUpEpoch"] != e)
                    || runs
                        .iter()
                        .find(|r| r["sessionId"] == session)
                        .is_some_and(|r| r["followUpEpoch"] != view["followUpEpoch"])
                {
                    return Err(MatterError::Rejected("VERSION_CONFLICT"));
                }
                if runs
                    .iter()
                    .any(|r| r["sessionId"] == session && r["state"] == "queued")
                {
                    let worker = supervisor
                        .cancel_bound_reservation(scope, &plan, operation, reason)
                        .map_err(MatterError::RuntimeRejected)?;
                    let current = self
                        .store
                        .read(scope, |r| r.ok_or(MatterStoreError::NotFound)?.get(&id))?;
                    return self.remember(scope,operation,&fingerprint,json!({"ok":true,"deduped":false,"scope":"run_only","matterId":id,"worker":worker,"stoppedLive":false,"cancelledRunId":run_id,"revision":current["revision"],"status":current["status"]}));
                }
                let worker = supervisor
                    .stop_worker(
                        scope,
                        &view,
                        view["version"].as_u64().ok_or_else(invalid)?,
                        reason,
                        false,
                    )
                    .map_err(MatterError::RuntimeRejected)?;
                let stopped_live = worker["disposition"] == "stopped";
                let current = self
                    .store
                    .read(scope, |r| r.ok_or(MatterStoreError::NotFound)?.get(&id))?;
                return self.remember(scope,operation,&fingerprint,json!({"ok":true,"deduped":false,"scope":"run_only","matterId":id,"worker":worker,"stoppedLive":stopped_live,"cancelledRunId":stopped_live.then_some(run_id),"revision":current["revision"],"status":current["status"],"lifecycleState":current["lifecycleState"]}));
            }
            let detail = self.get(scope, &id, &DetailPage::default())?;
            return self.remember(
                scope,
                operation,
                &fingerprint,
                json!({
                    "ok": true,
                    "deduped": false,
                    "matterId": id,
                    "scope": "run_only",
                    "cancelledRunId": null,
                    "stoppedLive": false,
                    "lifecycleState": detail["matter"]["lifecycleState"],
                    "status": detail["matter"]["status"],
                    "revision": detail["matter"]["revision"],
                }),
            );
        }
        let fingerprint = if force {
            json!(["cancel-matter", id, expected_opt, reason, cleanup, force])
        } else {
            // Keep existing operation receipts replayable across upgrades.
            json!(["cancel-matter", id, expected_opt, reason, cleanup])
        };
        if let Some(receipt) = self.replay(scope, operation, &fingerprint)? {
            return Ok(receipt);
        }
        let revision = match expected_opt {
            Some(rev) => rev,
            None => {
                let doc = self.store.read(scope, |read| {
                    read.ok_or(MatterStoreError::NotFound)?.get(&id)
                })?;
                doc["revision"].as_u64().ok_or_else(invalid)?
            }
        };
        let resolve_args = json!({
            "matterId": id,
            "operationId": operation,
            "expectedRevision": revision,
            "outcome": "cancelled",
            "summary": reason,
            "cleanupWorktree": cleanup,
        });
        self.resolve_supervised_with_fingerprint(
            supervisor,
            scope,
            holds_lease,
            &resolve_args,
            Some(fingerprint),
            force,
        )
    }

    pub fn post_supervised(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        holds_lease: bool,
        args: &Value,
    ) -> Result<Value> {
        self.post_supervised_with_delivery(supervisor, scope, holds_lease, args)
            .map(|(value, _)| value)
    }

    pub(crate) fn post_supervised_with_delivery(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        holds_lease: bool,
        args: &Value,
    ) -> Result<(Value, Option<String>)> {
        let raw_id = required_text(args, "matterId")?;
        let id = self.resolve_matter_id(scope, raw_id)?;
        let mut resolved = args.clone();
        resolved["matterId"] = json!(id);
        resolved["authorRole"] = json!("parent_bot");
        let value = self.matter_post(scope, &resolved, "parent_bot")?;
        if value["circuitBreakerTripped"] == true {
            return Ok((value, None));
        }
        let delivered = self.deliver_run_message(
            supervisor,
            scope,
            &id,
            required_text(&value, "eventId")?,
            holds_lease,
        )?;
        Ok((value, delivered))
    }

    fn live_runs_for_session(
        read: &MatterRead<'_>,
        matter_id: &str,
        session_id: &str,
    ) -> Result<Vec<Value>> {
        const PAGE_SIZE: u32 = 100;
        let mut matched = Vec::new();
        for offset in (0..).step_by(PAGE_SIZE as usize) {
            let page = read.runs(matter_id, offset, PAGE_SIZE, true)?;
            let last_page = page.len() < PAGE_SIZE as usize;
            matched.extend(
                page.into_iter()
                    .filter(|run| run["sessionId"].as_str() == Some(session_id)),
            );
            if last_page {
                break;
            }
        }
        Ok(matched)
    }

    fn record_supervised_run(&self, run: SupervisedRun<'_>) -> Result<Value> {
        let SupervisedRun {
            activation,
            contract,
            scope,
            matter_id,
            summary,
            plan,
            execution_mode,
            operation,
            spec,
            previous,
        } = run;
        let session_id = &summary.session_id;
        let binding = &plan["deliveryBinding"];
        let worktree = binding["worktreePath"].as_str().or_else(|| {
            (binding["effectiveIsolation"] == "none")
                .then(|| binding["executionRoot"].as_str())
                .flatten()
        });
        let base_sha = binding["baselineCommit"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| worktree.map(|path| head_sha(Path::new(path))))
            .filter(|sha| !sha.is_empty());
        let base_ref = plan["deliveryBinding"]["baseRef"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        let mut frozen = contract.get().clone();
        if previous.is_none()
            && (binding["executionIsolation"] == "worktree" || binding["repoKey"].is_string())
        {
            frozen.target_repo = binding["repoKey"].as_str().map(str::to_owned);
            frozen.base_ref = base_sha.clone().or_else(|| {
                let root = Path::new(binding["executionRoot"].as_str()?);
                root.join(".git")
                    .exists()
                    .then(|| head_sha(root))
                    .filter(|v| !v.is_empty())
            });
            if binding["executionIsolation"] == "worktree" {
                frozen.isolation = Isolation::Worktree
            }
        }
        let new_root = activation
            .as_ref()
            .is_some_and(|activation| activation.new_root);
        let parent_digest = if let Some(previous) = previous.as_deref().filter(|_| !new_root) {
            Some(
                self.store
                    .read(scope, |read| {
                        read.ok_or(MatterStoreError::NotFound)?
                            .execution_contract(previous)
                    })?
                    .map(|v| crate::sha256_json(&v))
                    .ok_or(MatterError::Rejected("contract_missing"))?,
            )
        } else {
            None
        };
        let digest = crate::sha256_json(&json!(frozen));
        let meta = json!({"deliveryContract":frozen.delivery(),"executionContract":frozen,"contractDigest":digest,"parentContractDigest":parent_digest,
            "runId": session_id,
            "sessionId": session_id,
            "epoch": plan["delegationOrigin"]["followUpEpoch"].as_u64().unwrap_or(0),
            "executionMode": execution_mode,
            "closed": false,
            "unknownOutcome": false,
            "externalSessionAlive": false,
            "baseSha": base_sha,
            "baseRef": base_ref,
            "worktree": worktree,
            "worktreeIdentity": plan["deliveryBinding"]["worktreePath"]
                .as_str()
                .and_then(|path| peer_store::matter::matter_directory_identity(Path::new(path))),
            "runtimeIdentity": plan["delegationOrigin"]["workerRuntimeSelection"],
            "previousRunId": previous,
        });
        let files = MatterFiles::new(&self.home);
        files
            .write_run_meta(matter_id, session_id, &meta.to_string())
            .map_err(file_error)?;
        let started_id = event_id(
            operation,
            if previous.is_some() { "handoff" } else { "run" },
        );
        let mut started = CollaborationEvent {
            kind: if previous.is_some() {
                "handoff_run"
            } else {
                "run_started"
            },
            role: "host",
            author: "host",
            run_id: Some(session_id.to_owned()),
            reply_to: None,
            blocking: false,
            body: if previous.is_some() {
                "Run handoff recorded."
            } else if summary.status == "blocked" {
                "Run recorded."
            } else {
                "Run started."
            },
            payload: json!({"executionContract":frozen,"contractDigest":digest,"parentContractDigest":parent_digest,
                "runId": session_id,
                "sessionId": session_id,
                "previousRunId": previous,
            }),
            artifact_path: Some(spec.relative_path.clone()),
            artifact_sha: Some(spec.sha256.clone()),
            event_id: &started_id,
        };
        let mut started_row = None;
        self.with_doc(scope, matter_id, |tx, doc| {
            if previous.is_none() {
                doc["initialExecutionContract"] = json!(frozen);
            }
            if let Some(previous_id) = previous.as_deref() {
                require_active(doc)?;
                let successor::Activation {
                    fingerprint, pack, ..
                } = activation.ok_or_else(invalid)?;
                if doc["pendingHandoff"]["phase"] != "stopping_old"
                    || doc["pendingHandoff"]["request"]["activeRunId"] != doc["activeRunId"]
                    || doc["pendingHandoff"]["request"]["lease"]
                        != json!(tx.handoff_lease_fence(matter_id, previous_id)?)
                    || doc["pendingHandoff"]["request"]["previous"] != previous_id
                    || doc["pendingHandoff"]["request"]["briefRevision"] != doc["briefRevision"]
                    || doc["pendingHandoff"]["request"]["contractDigest"] != digest
                    || !tx.advance_successor(
                        previous_id,
                        operation,
                        "activated",
                        Some(session_id),
                    )?
                {
                    return Err(MatterError::Rejected("handoff_conflict"));
                }
                if doc["pendingHandoff"]["request"]["ownerApproved"] == true {
                    started.role = "owner";
                    started.author = "owner";
                } else {
                    started.payload["retryBaseline"] =
                        self.retry_baseline(tx, matter_id, Some(previous_id))?;
                }
                doc["pendingHandoff"]["phase"] = json!("activated");
                doc["pendingHandoff"]["fingerprint"] = fingerprint.clone();
                doc["pendingHandoff"]["pack"] = pack.clone();
                doc["pendingHandoff"]["next"] = json!(session_id);
                doc["pendingHandoff"]["baseSha"] = json!(base_sha);
                // Never infer a cancelled Worker from a handoff request.
                // Only the terminal ledger can close the old execution.
                tx.activate_prepared_successor(matter_id, previous_id, operation, session_id)?;
            }
            let mut run = super::execution::run_fact(
                plan,
                summary,
                execution_mode,
                doc["briefRevision"].as_u64().unwrap_or(1),
            );
            run["executionContract"] = json!(frozen);
            let epoch = meta["epoch"].as_u64().unwrap_or(0);
            if previous.is_some() && doc["candidateReview"]["candidate"].is_object() {
                doc["candidateReview"]["phase"] =
                    json!(peer_protocol::project_matter::MatterReviewPhase::RevisionRequested);
            }
            let reserved = tx.run(matter_id, session_id, epoch)?;
            let blocked = reserved["state"] == "blocked"
                && plan["checkpointRun"].is_null()
                && reserved["planId"] == plan["planId"]
                && reserved["preparationAttempt"] == plan["preparationAttempt"];
            if !blocked {
                if reserved["state"] != "queued" || reserved["runId"] != plan["checkpointRun"] {
                    return Err(MatterError::Rejected("handoff_conflict"));
                }
                activate_run(doc, reserved["runId"].as_str().ok_or_else(invalid)?)?;
            }
            let started_exists = tx.matter_event(matter_id, &started_id)?.is_some();
            if !blocked && !started_exists {
                started_row = Some(tx.append_matter_event(matter_id, started.into())?);
            }
            super::execution::record_run_blocker(tx, matter_id, &run, None)?;
            if !started_exists && run["state"] == "blocked" {
                let op = Operation {
                    scope,
                    id: operation,
                    actor: Actor::Host,
                    memory_refs: &[],
                };
                let activity = op.record(tx, doc, "status_changed", "", run.clone())?;
                tx.notify_task(
                    matter_id,
                    &activity.activity_id,
                    &json!({"reason":"dispatch_blocked"}),
                )?;
            }
            Ok(())
        })?;
        if let Some(row) = started_row {
            self.mirror_event(matter_id, &row);
        }
        let detail = self.get(scope, matter_id, &DetailPage::default())?;
        Ok(json!({
            "ok": true,
            "deduped": false,
            "matterId": matter_id,
            "runId": session_id,
            "sessionId": session_id,
            "revision": detail["matter"]["revision"],
            "lifecycleState": detail["matter"]["lifecycleState"],
            "waitingOn": detail["matter"]["waitingOn"],
            "specArtifact": pointer("spec", spec),
            "worktree": worktree,
            "baseSha": base_sha,
        }))
    }
}

fn require_worktree_receipt(receipt: &mut Value, plan: Option<&Value>) {
    if receipt["ok"] != true {
        return;
    }
    // A replay can describe a checkout that has already been cleaned. Its
    // recorded path still distinguishes a managed checkout from the old fallback.
    let checkout_is_bound = plan.is_some_and(|plan| {
        let binding = &plan["deliveryBinding"];
        receipt["worktree"].is_string()
            && (receipt["worktree"] == binding["worktreePath"]
                || receipt["worktree"] == binding["priorWorktreePath"])
    });
    let has_frozen_base = receipt["baseSha"]
        .as_str()
        .is_some_and(crate::worktree::valid_oid);
    if checkout_is_bound && has_frozen_base {
        return;
    }
    let reason = plan
        .and_then(super::execution::run_block_reason)
        .unwrap_or(super::execution::UNKNOWN_BLOCK_REASON);
    receipt["ok"] = json!(false);
    receipt["error"] = json!("WORKTREE_PREPARATION_BLOCKED");
    receipt["worktree"] = Value::Null;
    if !has_frozen_base {
        receipt["baseSha"] = Value::Null;
    }
    receipt["blockReason"] = json!(crate::runner::clip_utf8_bytes(reason, 160));
}

fn head_sha(path: &Path) -> String {
    Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|sha| sha.trim().to_owned())
        .filter(|sha| sha.len() == 40)
        .unwrap_or_default()
}

pub(crate) fn external_resume(
    home: &Path,
    scope: &str,
    matter_id: &str,
    run_id: &str,
    control: Option<&str>,
) -> Result<ResumeChoice> {
    let service = MatterService::new(home);
    let meta = service.meta(matter_id, run_id);
    if meta["unknownOutcome"] == true {
        return Ok(ResumeChoice::RefuseUnknown);
    }
    match meta["externalSessionRef"].as_str() {
        Some(session)
            if !session.is_empty()
                && control.is_some_and(|digest| {
                    !digest.is_empty() && meta["controlFingerprint"] == digest
                })
                && (meta["externalSessionResumable"] == true
                    || meta["externalSessionAlive"] != false) =>
        {
            Ok(ResumeChoice::Continue(session.to_owned()))
        }
        Some(session) if !session.is_empty() => Ok(ResumeChoice::Degrade {
            events: event_digest(&service, scope, matter_id),
        }),
        _ => Ok(ResumeChoice::Fresh),
    }
}

fn event_digest(service: &MatterService, scope: &str, matter_id: &str) -> String {
    let rows = service
        .store
        .list_matter_events(scope, matter_id, 0, 200)
        .unwrap_or_default();
    let mut text = String::new();
    for row in rows.iter().skip(rows.len().saturating_sub(8)) {
        let line = format!("{} {}", row.kind, row.body);
        let clipped = crate::runner::clip_utf8_bytes(&line, 160);
        if text.len() + clipped.len() > 1200 {
            break;
        }
        text.push_str(clipped);
        text.push('\n');
    }
    text
}

pub(crate) fn admit_external_run(
    home: &Path,
    scope: &str,
    matter_id: &str,
    run_id: &str,
    worktree: &Path,
    base_sha: Option<&str>,
    launch: Option<&peer_store::matter::v10::WorkerLaunch>,
) -> Result<Option<i64>> {
    let required_epoch = launch.map(|p| p.epoch);
    if !valid_run_token(run_id) {
        return Ok(None);
    }
    let service = MatterService::new(home);
    let files = MatterFiles::new(home);
    service.read(scope, |r| {
        let tx = r.ok_or(MatterStoreError::NotFound)?;
        crate::orchestration::workbench::guard_matter(tx, matter_id)?;
        if tx.retired_worker(run_id, required_epoch.unwrap_or(0))? {
            return Err(MatterError::Rejected("WORKTREE_FENCED"));
        }
        Ok(())
    })?;
    let mut meta = service.meta(matter_id, run_id);
    let write_binding = |meta: &mut Value, token: Option<i64>| {
        if let Some(token) = token {
            meta["leaseToken"] = json!(token);
        }
        meta["worktree"] = json!(worktree);
        if let Some(sha) = base_sha.filter(|sha| !sha.is_empty()) {
            meta["baseSha"] = json!(sha);
        }
        files
            .write_run_meta(matter_id, run_id, &meta.to_string())
            .map_err(file_error)
    };
    if let Some(proof) = launch {
        let epoch = proof.epoch;
        if proof.session != run_id || proof.matter != matter_id || proof.workspace != scope {
            return Err(invalid());
        }
        if meta["unknownOutcome"] == true {
            return Err(MatterError::Rejected("execution_outcome_unknown"));
        }
        let lease = service.store.claim_preflight_worker(proof, now_ms())?;
        if meta["externalSessionEpoch"].is_null()
            && (meta["externalSessionRef"].is_string() || meta["externalSessionAlive"] == true)
        {
            // Keep the provenance of the resumable session when starting a new episode.
            meta["externalSessionEpoch"] = json!(meta["epoch"].as_u64().unwrap_or_default());
        }
        meta["epoch"] = json!(epoch);
        // Failure after claim leaves the execution fenced for reconciliation.
        write_binding(&mut meta, Some(lease.fencing_token))?;
        return Ok(Some(lease.fencing_token));
    }
    #[cfg(not(test))]
    {
        Err(MatterError::Rejected("LEASE_REQUIRED"))
    }
    #[cfg(test)]
    match service
        .store
        .acquire_run_lease(scope, matter_id, run_id, now_ms())
    {
        Ok(lease) => {
            write_binding(&mut meta, Some(lease.fencing_token))?;
            Ok(Some(lease.fencing_token))
        }
        Err(MatterStoreError::NotFound) => Ok(None),
        Err(MatterStoreError::SessionOwned) => {
            let token = meta["leaseToken"].as_i64();
            write_binding(&mut meta, token)?;
            Ok(token)
        }
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn beat_external_lease(
    home: &Path,
    scope: &str,
    _matter_id: &str,
    run_id: &str,
    token: i64,
) -> Result<()> {
    MatterService::new(home)
        .store
        .heartbeat_run_lease(scope, run_id, token, now_ms())?;
    Ok(())
}

pub(crate) fn beat_external_lease_status(
    home: &Path,
    scope: &str,
    _matter_id: &str,
    run_id: &str,
    token: i64,
) -> peer_store::matter::LeaseBeatStatus {
    MatterService::new(home)
        .store
        .heartbeat_run_lease_status(scope, run_id, token, now_ms())
}

pub(crate) fn release_external_lease(
    home: &Path,
    scope: &str,
    run_id: &str,
    token: i64,
) -> Result<()> {
    crate::matter::path_lease::PathLeaseManager::for_home(home).release_run(run_id);
    MatterService::new(home)
        .store
        .release_run_lease(scope, run_id, token, now_ms())?;
    Ok(())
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
mod tests {
    use super::*;
    use peer_store::matter::MatterStore;

    const SCOPE: &str = "ws-adr159";

    fn args(operation: &str, spec: &str) -> Value {
        json!({
            "operationId": operation,
            "title": "Ship the bus",
            "goal": "Hand the full specification to the worker.",
            "constraints": ["Keep the old tools."],
            "doneMeans": ["The report and diff are on disk."],
            "specBody": spec,"deliveryContract":"research_report",
            "workspaceMode": "read_only",
        })
    }

    fn dispatch(service: &MatterService, operation: &str, spec: &str) -> Value {
        service
            .matter_dispatch(SCOPE, &args(operation, spec))
            .unwrap()
    }

    #[test]
    fn dispatch_replays_the_same_fingerprint_and_conflicts_on_a_different_spec() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let first = dispatch(&service, "op-dispatch", "Full specification.\n");
        let mut changed = args("op-dispatch", "Full specification.\n");
        changed["deliveryContract"] = json!("conditional_fix");
        assert!(matches!(
            service.matter_dispatch(SCOPE, &changed),
            Err(MatterError::Store(MatterStoreError::OperationConflict))
        ));
        let second = dispatch(&service, "op-dispatch", "Full specification.\n");
        assert_eq!(first["matterId"], second["matterId"]);
        assert_eq!(first["runId"], second["runId"]);
        assert_eq!(second["deduped"], true);
        let conflict =
            service.matter_dispatch(SCOPE, &args("op-dispatch", "Different specification.\n"));
        assert!(matches!(
            conflict,
            Err(MatterError::Store(MatterStoreError::OperationConflict))
        ));
    }

    #[test]
    fn legacy_worktree_receipt_does_not_claim_the_workspace_as_a_checkout() {
        let mut receipt = json!({"ok":true,"worktree":"workspace","baseSha":""});
        let plan = json!({"deliveryBinding":{"isolationDiagnostic":{"reasonCode":"needs-target"}}});
        require_worktree_receipt(&mut receipt, Some(&plan));
        assert_eq!(receipt["ok"], false);
        assert_eq!(receipt["blockReason"], "needs-target");
        assert!(receipt["worktree"].is_null() && receipt["baseSha"].is_null());
    }

    #[test]
    fn six_state_cycle_keeps_one_run() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = dispatch(
            &service,
            "op-cycle",
            "Specification body that stays on disk.\n",
        );
        let matter = opened["matterId"].as_str().unwrap();
        let run = opened["runId"].as_str().unwrap().to_owned();
        let state = |service: &MatterService| {
            service
                .matter_read(SCOPE, &json!({"matterId": matter}))
                .unwrap()["lifecycleState"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(state(&service), "working");
        service
            .matter_post(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-progress","kind":"progress","body":"Still working."}),
                "worker",
            )
            .unwrap();
        assert_eq!(state(&service), "working");
        let question = service
            .matter_post(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-question","kind":"question","body":"Which file should I edit?"}),
                "worker",
            )
            .unwrap();
        assert_eq!(question["lifecycleState"], "waiting_input");
        assert_eq!(question["waitingOn"], "parent_bot");
        service
            .matter_post(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-reply","kind":"reply","replyTo":question["eventId"],"body":"Edit the spec consumer."}),
                "parent_bot",
            )
            .unwrap();
        assert_eq!(state(&service), "working");
        let submitted = service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-submit","runId":run,"shortSummary":"First candidate.","reportBody":"Checks passed.\n"}),
                false,
            )
            .unwrap();
        assert_eq!(submitted["lifecycleState"], "in_review");
        let revision = service
            .matter_read(SCOPE, &json!({"matterId": matter}))
            .unwrap();
        service
            .request_revision(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-revise","expectedRevision":revision["revision"],"body":"Cover the empty path.","mustFix":["empty path"]}),
            )
            .unwrap();
        assert_eq!(state(&service), "working");
        service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-submit-2","runId":run,"shortSummary":"Second candidate.","reportBody":"Empty path covered.\n"}),
                false,
            )
            .unwrap();
        assert_eq!(state(&service), "in_review");
        let current = service
            .matter_read(SCOPE, &json!({"matterId": matter}))
            .unwrap();
        let resolved = service
            .matter_resolve(
                SCOPE,
                &json!({
                    "matterId": matter,
                    "operationId": "op-done",
                    "expectedRevision": current["revision"],
                    "outcome": "done",
                    "summary": "Accepted from the stored report.",
                }),
            )
            .unwrap();
        assert_eq!(resolved["lifecycleState"], "done");
        assert_eq!(resolved["status"], "delivered");
        let delivered = service
            .matter_read(SCOPE, &json!({"matterId":matter}))
            .unwrap();
        assert_eq!(delivered.get("activeRunId"), Some(&Value::Null));
        assert_eq!(delivered.get("activeRun"), Some(&Value::Null));
        assert_eq!(delivered["latestRun"]["runId"], run);
        assert_eq!(delivered["latestRun"]["hostStatus"], "result_ready");
    }

    #[test]
    fn late_submit_during_cancel_settling_does_not_reopen() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = dispatch(&service, "op-late", "Specification.\n");
        let matter = opened["matterId"].as_str().unwrap();
        let before = service
            .matter_read(SCOPE, &json!({"matterId": matter}))
            .unwrap();
        service
            .cancel(
                SCOPE,
                "op-cancel",
                matter,
                peer_store::matter::MatterVersions {
                    revision: before["revision"].as_u64().unwrap(),
                    brief_revision: before["briefRevision"].as_u64(),
                },
                "Stop this run.",
            )
            .unwrap();
        let resources = home
            .path()
            .join("project-runtime/execution-resources.sqlite");
        std::fs::write(&resources, b"unknownCalls-claim-stays").unwrap();
        let submitted = service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-late-submit","shortSummary":"Late notes.","reportBody":"Archived after cancel.\n"}),
                false,
            )
            .unwrap();
        assert_eq!(submitted["late"], true);
        assert_ne!(submitted["status"], "delivered");
        assert_eq!(
            std::fs::read(&resources).unwrap(),
            b"unknownCalls-claim-stays"
        );
        let detail = service.get(SCOPE, matter, &DetailPage::default()).unwrap();
        assert_eq!(detail["matter"]["cancelSettling"], true);
        assert_ne!(detail["matter"]["status"], "delivered");
    }

    #[test]
    fn resolve_without_a_report_stays_reviewable() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = dispatch(&service, "op-evidence", "Specification.\n");
        let matter = opened["matterId"].as_str().unwrap();
        let current = service
            .matter_read(SCOPE, &json!({"matterId": matter}))
            .unwrap();
        let rejected = service.matter_resolve(
            SCOPE,
            &json!({"matterId":matter,"operationId":"op-too-soon","expectedRevision":current["revision"],"outcome":"done","summary":"No report yet."}),
        );
        assert!(matches!(
            rejected,
            Err(MatterError::Rejected("MATTER_EVIDENCE_REQUIRED"))
        ));
        assert_eq!(
            service
                .matter_read(SCOPE, &json!({"matterId": matter}))
                .unwrap()["lifecycleState"],
            "working"
        );
    }

    #[test]
    fn matter_read_projects_run_scalars_and_retains_full_ui_detail() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened=service.create_user(SCOPE,"op-projection",parse(json!({"title":"Project run","goal":"Keep scalar summary","doneMeans":"Detail retained"})).unwrap()).unwrap().receipt;
        let matter = opened["matterId"].as_str().unwrap();
        let session = uuid::Uuid::new_v4().to_string();
        let mut run = run_document("write", "running", "running", &session, &session);
        run["deliveryContract"] = json!("research_report");
        run["deliveryBinding"] = json!({
            "worktreePath": "goal-plans/worktrees/plan/plan",
            "branch": "PeerAgent/task/example",
            "diagnostics": "x".repeat(1800),
        });
        run["runtimeIdentity"] = json!({
            "manifestId": "codex", "model": "test-model", "effort": "high",
            "launchSpec": {"prompt": "x".repeat(1800)},
        });
        run["launchSpec"] = json!({"prompt": "x".repeat(300)});
        service
            .with_doc(SCOPE, matter, |tx, _| {
                tx.link_run(matter, &session, 0, &run)?;
                Ok(())
            })
            .unwrap();

        let read = service
            .matter_read(SCOPE, &json!({"matterId":matter}))
            .unwrap();
        let summary = &read["activeRun"];
        assert_eq!(read["activeRunId"], session);
        assert_eq!(summary, &read["latestRun"]);
        assert_eq!(summary["runId"], session);
        assert_eq!(summary["sessionId"], session);
        assert_eq!(summary["state"], "running");
        assert_eq!(summary["engine"], "codex");
        assert_eq!(summary["model"], "test-model");
        assert_eq!(summary["effort"], "high");
        assert_eq!(
            summary["worktreePath"],
            run["deliveryBinding"]["worktreePath"]
        );
        assert_eq!(summary["branch"], run["deliveryBinding"]["branch"]);
        assert_eq!(summary["startedAt"], run["startedAt"]);
        for field in ["deliveryBinding", "runtimeIdentity", "launchSpec"] {
            assert!(summary.get(field).is_none(), "{summary}");
        }
        assert!(read.to_string().len() < 1800, "{read}");
        let detail = service.get(SCOPE, matter, &DetailPage::default()).unwrap();
        for field in ["deliveryBinding", "runtimeIdentity", "launchSpec"] {
            assert_eq!(detail["runs"][0][field], run[field]);
        }
        // A late rebind cannot replace frozen runtime metadata or fabricate a settled review.
        let mut changed = run.clone();
        changed["runtimeIdentity"]["model"] = json!("other-model");
        service
            .with_doc(SCOPE, matter, |tx, _| {
                tx.link_run(matter, &session, 0, &changed)?;
                Ok(())
            })
            .unwrap();
        let review = "later-review";
        assert!(
            service
                .with_doc(SCOPE, matter, |tx, _| {
                    tx.link_run(
                        matter,
                        review,
                        0,
                        &run_document(
                            "read_only_review",
                            "settled",
                            "result_ready",
                            review,
                            review,
                        ),
                    )?;
                    Ok(())
                })
                .is_err()
        );
        let read = service
            .matter_read(SCOPE, &json!({"matterId":matter}))
            .unwrap();
        assert_eq!(read["activeRunId"], session);
        assert_eq!(&read["activeRun"], summary);
        let mut legacy = run;
        legacy.as_object_mut().unwrap().remove("runId");
        assert_eq!(
            super::super::projection::summarize_run(&legacy)["runId"],
            session
        );
    }

    #[test]
    fn matter_read_keeps_only_the_latest_run_after_cancellation() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (entry, profile) = host.bind_workspace(repo.path(), None).unwrap();
        let scope = &entry.workspace_id;
        host.ensure_lease(scope).unwrap();
        let service = MatterService::new(home.path());
        let mut request = args("op-cancel-summary", "Specification.");
        request["isolation"] = json!("none");
        request["workspaceMode"] = json!("read_only");
        let opened = service
            .dispatch_supervised(
                host.supervisor(),
                &LiveDispatch {
                    scope,
                    workspace: repo.path(),
                    conversation_id: &host.logical_main(&profile).unwrap(),
                    anchors: &[],
                    holds_lease: true,
                },
                &request,
            )
            .unwrap();
        let matter = &opened["matterId"];
        service
            .cancel_supervised(
                host.supervisor(),
                scope,
                true,
                &json!({"matterId":matter,"operationId":"op-cancel-summary-done","reason":"Stop."}),
            )
            .unwrap();
        let read = service
            .matter_read(scope, &json!({"matterId":matter}))
            .unwrap();
        assert_eq!(read.get("activeRunId"), Some(&Value::Null));
        assert_eq!(read.get("activeRun"), Some(&Value::Null));
        assert_eq!(read["latestRun"]["runId"], opened["runId"]);
        assert_eq!(read["latestRun"]["state"], "settled");
        assert_eq!(read["latestRun"]["hostStatus"], "cancelled");
        assert!(read["latestRun"]["endedAt"].is_string());
    }

    #[test]
    fn matter_list_uses_the_stored_update_clock_in_every_group() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        for (group, status, needs_you) in [
            ("active", "in_progress", false),
            ("needsYou", "in_progress", true),
            ("cancelled", "cancelled", false),
            ("delivered", "delivered", false),
        ] {
            let opened = dispatch(&service, group, "Spec.\n");
            let matter = opened["matterId"].as_str().unwrap();
            service
                .with_doc(SCOPE, matter, |_, doc| {
                    doc["status"] = json!(status);
                    if status == "delivered" {
                        doc["delivery"] = json!({"summary":"Clock fixture","deliveredAt":now()});
                    }
                    doc["needsYou"] = json!(needs_you);
                    Ok(())
                })
                .unwrap();
            let listed = service.list(SCOPE, &ListPage::default()).unwrap();
            let row = listed[group]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["matterId"] == matter)
                .unwrap();
            let detail = service.get(SCOPE, matter, &DetailPage::default()).unwrap();
            assert_eq!(row["updatedAt"], detail["matter"]["updatedAt"]);
            assert!(
                chrono::DateTime::parse_from_rfc3339(row["updatedAt"].as_str().unwrap()).is_ok()
            );
        }
    }

    #[test]
    fn matter_cancel_validates_force_and_can_revisit_a_cancelled_worktree() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(repo.path())
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-b", "main"]);
        std::fs::write(repo.path().join("tracked"), b"base").unwrap();
        git(&["add", "tracked"]);
        git(&[
            "-c",
            "user.name=Peer Test",
            "-c",
            "user.email=peer@example.com",
            "commit",
            "-m",
            "base",
        ]);
        let base = git(&["rev-parse", "HEAD"]);
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (workspace, profile) = host.bind_workspace(repo.path(), None).unwrap();
        let scope = &workspace.workspace_id;
        host.ensure_lease(scope).unwrap();
        let lease_epoch = host.lease_epoch(scope).expect("host lease epoch");
        let parent = host.logical_main(&profile).unwrap();
        let supervisor = host.supervisor();
        let service = MatterService::fixture(home.path(), SCOPE);
        for scenario in ["retry", "direct", "orphan", "main", "external", "symlink"] {
            host.ensure_lease(scope).unwrap();
            let mut request = args(scenario, "Specification.\n");
            request["deliveryContract"] = json!("code_patch");
            request["workspaceMode"] = json!("worktree");
            request["isolation"] = json!("worktree");
            let opened = service
                .dispatch_supervised(
                    supervisor,
                    &LiveDispatch {
                        scope,
                        workspace: repo.path(),
                        conversation_id: &parent,
                        anchors: &[],
                        holds_lease: true,
                    },
                    &request,
                )
                .unwrap_or_else(|e| panic!("{scenario}: {e:?}"));
            let matter = opened["matterId"].as_str().unwrap();
            let session = opened["runId"].as_str().unwrap();
            let mut plan = supervisor.find_plan_by_session(scope, session).unwrap();
            let tree =
                Path::new(plan["deliveryBinding"]["worktreePath"].as_str().unwrap()).to_owned();
            std::fs::write(tree.join("tracked"), b"modified").unwrap();
            std::fs::write(tree.join("untracked"), b"unsaved").unwrap();
            let external = tempfile::tempdir().unwrap();
            std::fs::write(external.path().join("keep"), b"keep").unwrap();
            let mut cancel = json!({
                "matterId":matter, "operationId":format!("cancel-{scenario}"),
                "reason":"Discard the worktree.", "cleanupWorktree":true,
            });
            if scenario == "retry" {
                for value in [json!("true"), json!(1), Value::Null] {
                    cancel["force"] = value;
                    assert!(matches!(
                        service.cancel_supervised(supervisor, scope, true, &cancel),
                        Err(MatterError::Rejected("INVALID_ARGUMENTS"))
                    ));
                }
                cancel["force"] = json!(true);
                cancel["cleanupWorktree"] = json!(false);
                assert!(matches!(
                    service.cancel_supervised(supervisor, scope, true, &cancel),
                    Err(MatterError::Rejected("INVALID_ARGUMENTS"))
                ));
                cancel.as_object_mut().unwrap().remove("force");
                cancel["cleanupWorktree"] = json!(true);
                let kept = service
                    .cancel_supervised(supervisor, scope, true, &cancel)
                    .unwrap();
                assert_eq!(kept["status"], "cancelled");
                let current_plan = supervisor.find_plan_by_session(scope, session).unwrap();
                assert_eq!(
                    kept["worktreeCleanup"]["reason"],
                    "dirty_worktree",
                    "{kept} plan status: {} phase: {}; repeat stop: {:?}",
                    current_plan["status"],
                    current_plan["delegationOrigin"]["phase"],
                    supervisor
                        .cancel_session_by_agent(scope, session, "test failed", true)
                        .map(|s| s.status),
                );
                assert!(
                    kept["worktreeCleanup"]["message"]
                        .as_str()
                        .unwrap()
                        .contains("force: true")
                );
                assert_eq!(std::fs::read(tree.join("untracked")).unwrap(), b"unsaved");
                cancel["operationId"] = json!("retry-without-force");
                let kept_again = service
                    .cancel_supervised(supervisor, scope, true, &cancel)
                    .unwrap();
                assert_eq!(kept_again["worktreeCleanup"]["reason"], "dirty_worktree");
                // The later review cannot be invented by rebinding a terminal document.
                let review = "later-review";
                assert!(
                    service
                        .with_doc(scope, matter, |tx, _| {
                            tx.link_run(
                                matter,
                                review,
                                0,
                                &run_document(
                                    "read_only_review",
                                    "settled",
                                    "result_ready",
                                    review,
                                    review,
                                ),
                            )?;
                            Ok(())
                        })
                        .is_err()
                );
                cancel["operationId"] = json!("retry-with-force");
            } else if scenario == "orphan" {
                let gitdir = std::fs::read_to_string(tree.join(".git")).unwrap();
                std::fs::remove_dir_all(gitdir.trim().strip_prefix("gitdir: ").unwrap()).unwrap();
            } else if matches!(scenario, "main" | "external") {
                plan["deliveryBinding"]["worktreePath"] = if scenario == "main" {
                    json!(repo.path().canonicalize().unwrap())
                } else {
                    json!(external.path().canonicalize().unwrap())
                };
                // Simulate storage corruption of the actual binding. A Worker checkpoint
                // cannot replace the frozen worktree path.
                let db = rusqlite::Connection::open(
                    home.path().join(peer_store::matter::MATTER_DATABASE),
                )
                .unwrap();
                assert_eq!(db.execute("UPDATE run_resources SET resource_json=json_set(resource_json,'$.deliveryBinding.worktreePath',?1) WHERE run_id=?2",
                    rusqlite::params![plan["deliveryBinding"]["worktreePath"].as_str().unwrap(),session]).unwrap(),1);
            } else if scenario == "symlink" {
                #[cfg(unix)]
                {
                    std::fs::rename(&tree, tree.with_extension("saved")).unwrap();
                    std::os::unix::fs::symlink(external.path(), &tree).unwrap();
                }
                #[cfg(not(unix))]
                continue;
            }
            host.heartbeat_logical_input(scope, &lease_epoch).unwrap();
            cancel["force"] = json!(true);
            let result = service
                .cancel_supervised(supervisor, scope, true, &cancel)
                .unwrap();
            assert_eq!(result["status"], "cancelled", "{result}");
            if matches!(scenario, "main" | "external" | "symlink") {
                assert_eq!(
                    result["worktreeCleanup"]["reason"], "UNSAFE_WORKTREE_PATH",
                    "{result}"
                );
                assert!(tree.exists());
            } else {
                assert_eq!(
                    result["worktreeCleanup"],
                    json!({"cleaned":true,"forced":true,
                        "branch":plan["deliveryBinding"]["branch"], "branchDeleted":true}),
                    "{result}"
                );
                assert!(!tree.exists());
                assert!(
                    !git(&["worktree", "list", "--porcelain"]).contains(tree.to_str().unwrap())
                );
                if scenario == "orphan" {
                    assert!(
                        !git(&[
                            "branch",
                            "--list",
                            plan["deliveryBinding"]["branch"].as_str().unwrap()
                        ])
                        .contains("PeerAgent/task")
                    );
                }
                if scenario == "retry" {
                    let replay = service
                        .cancel_supervised(supervisor, scope, true, &cancel)
                        .unwrap();
                    assert_eq!(replay["deduped"], true);
                    assert_eq!(replay["worktreeCleanup"], result["worktreeCleanup"]);
                    cancel["force"] = json!(false);
                    assert!(matches!(
                        service.cancel_supervised(supervisor, scope, true, &cancel),
                        Err(MatterError::Store(MatterStoreError::OperationConflict))
                    ));
                    let read = service
                        .matter_read(scope, &json!({"matterId":matter}))
                        .unwrap();
                    assert!(
                        read["events"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|event| event["payload"]["worktreeCleanup"]["forced"] == true)
                    );
                }
            }
            assert_eq!(git(&["rev-parse", "HEAD"]), base);
            assert_eq!(std::fs::read(repo.path().join("tracked")).unwrap(), b"base");
            assert_eq!(
                std::fs::read(external.path().join("keep")).unwrap(),
                b"keep"
            );
        }
    }

    #[test]
    fn handoff_pack_is_a_pointer_and_the_brief_reads_back() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = dispatch(&service, "op-hand", "Original specification.\n");
        let matter = opened["matterId"].as_str().unwrap();
        let handed = service
            .matter_handoff_run(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-next","brief":"Continue from the stored spec.\n"}),
            )
            .unwrap();
        assert_eq!(
            service.meta(matter, handed["runId"].as_str().unwrap())["leaseToken"],
            handed["leaseToken"]
        );
        let pack = handed["handoff"].to_string();
        assert!(pack.len() <= 8192);
        assert!(handed["handoff"]["runBrief"]["sha256"].is_string());
        let path = handed["handoff"]["runBrief"]["relativePath"]
            .as_str()
            .unwrap();
        let read = service
            .read_collaboration_artifact(SCOPE, matter, path, 0, 4096)
            .unwrap();
        assert_eq!(read["sha256"], handed["handoff"]["runBrief"]["sha256"]);
        assert_eq!(read["text"], "Continue from the stored spec.\n");
        let closed = service.matter_submit(
            SCOPE,
            &json!({"matterId":matter,"operationId":"op-old","runId":opened["runId"],"shortSummary":"Old run.","reportBody":"Too late.\n"}),
            false,
        );
        assert!(matches!(closed, Err(MatterError::Rejected("RUN_CLOSED"))));
    }

    #[test]
    fn external_exit_synthesizes_the_report_and_a_dead_session_degrades() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = dispatch(&service, "op-auto", "Specification.\n");
        let matter = opened["matterId"].as_str().unwrap();
        let run = opened["runId"].as_str().unwrap();
        auto_submit_external(
            home.path(),
            &json!({"workspaceId":SCOPE,"delegationOrigin":{"matterId":matter,"sessionId":run}}),
            "Engine finished.\n",
        )
        .unwrap();
        let read = service
            .matter_read(SCOPE, &json!({"matterId": matter}))
            .unwrap();
        assert_eq!(read["lifecycleState"], "in_review");
        let events = read["events"].as_array().unwrap();
        assert!(events.iter().any(|event| {
            event["kind"] == "submission" && event["payload"]["autoSynthesized"] == true
        }));
        remember_external_session(home.path(), matter, run, "thread-1", Some("current")).unwrap();
        for stale in [None, Some("previous")] {
            assert!(matches!(
                external_resume(home.path(), SCOPE, matter, run, stale).unwrap(),
                ResumeChoice::Degrade { .. }
            ));
        }
        assert!(matches!(
            external_resume(home.path(), SCOPE, matter, run,Some("current")).unwrap(),
            ResumeChoice::Continue(session) if session == "thread-1"
        ));
        let mut meta = service.meta(matter, run);
        meta["externalSessionAlive"] = json!(false);
        MatterFiles::new(home.path())
            .write_run_meta(matter, run, &meta.to_string())
            .unwrap();
        assert!(matches!(
            external_resume(home.path(), SCOPE, matter, run, Some("current")).unwrap(),
            ResumeChoice::Degrade { .. }
        ));
        meta["unknownOutcome"] = json!(true);
        MatterFiles::new(home.path())
            .write_run_meta(matter, run, &meta.to_string())
            .unwrap();
        assert!(matches!(
            external_resume(home.path(), SCOPE, matter, run, Some("current")).unwrap(),
            ResumeChoice::RefuseUnknown
        ));
    }

    #[test]
    fn expired_run_lease_does_not_release_unknown_claims() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = dispatch(&service, "op-lease", "Specification.\n");
        let run = opened["runId"].as_str().unwrap();
        let token = opened["leaseToken"].as_i64().unwrap();
        let store = MatterStore::new(home.path());
        store
            .heartbeat_run_lease(SCOPE, run, token, now_ms())
            .unwrap();
        let resources = home
            .path()
            .join("project-runtime/execution-resources.sqlite");
        std::fs::create_dir_all(resources.parent().unwrap()).unwrap();
        std::fs::write(&resources, br#"{"unknownCalls":["call-1"]}"#).unwrap();
        let before = std::fs::read(&resources).unwrap();
        assert_eq!(
            store.reclaim_expired_run_leases(now_ms() + 60_000).unwrap(),
            1
        );
        assert_eq!(std::fs::read(&resources).unwrap(), before);
        let renewed = store
            .acquire_run_lease(
                SCOPE,
                opened["matterId"].as_str().unwrap(),
                run,
                now_ms() + 60_000,
            )
            .unwrap();
        assert!(renewed.fencing_token > token);
    }

    fn assert_latest_seq(service: &MatterService, matter: &str, expected: i64) {
        let detail = service.get(SCOPE, matter, &DetailPage::default()).unwrap();
        assert_eq!(detail["matter"]["latestSeq"], expected);
        let list = service.list(SCOPE, &ListPage::default()).unwrap();
        let listed = ["needsYou", "active", "delivered", "cancelled"]
            .into_iter()
            .filter_map(|key| list[key].as_array().cloned())
            .flatten()
            .find(|row| row["matterId"] == matter)
            .unwrap();
        assert_eq!(listed["latestSeq"], expected);
        let events = service.collaboration_events(SCOPE, matter, 0, 50).unwrap();
        assert_eq!(events["latestSeq"], expected);
        let max = events["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|event| event["seq"].as_i64())
            .max()
            .unwrap();
        assert_eq!(max, expected);
    }

    #[test]
    fn latest_seq_matches_the_event_stream_after_every_step() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = dispatch(&service, "op-seq", "Specification.\n");
        let matter = opened["matterId"].as_str().unwrap();
        assert_latest_seq(&service, matter, 1);
        let mailbox = || {
            let db = rusqlite::Connection::open_with_flags(
                home.path().join(peer_store::matter::MATTER_DATABASE),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            db.query_row("SELECT count(*) FROM worker_mailbox", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
        };
        let before = mailbox();
        service
            .matter_post(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-seq-progress","kind":"progress","body":"Working."}),
                "worker",
            )
            .unwrap();
        assert_eq!(mailbox(), before);
        assert_latest_seq(&service, matter, 2);
        service
            .matter_post(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-seq-question","kind":"question","body":"Which file?"}),
                "worker",
            )
            .unwrap();
        // No Worker was admitted for this collaboration log. A question
        // remains visible without manufacturing a runnable mailbox entry.
        assert_eq!(mailbox(), before);
        let log = service.collaboration_events(SCOPE, matter, 2, 50).unwrap();
        assert_eq!(log["events"][0]["kind"], "question");
        assert_latest_seq(&service, matter, 3);
        service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-seq-submit","shortSummary":"Ready.","reportBody":"Ready.\n"}),
                false,
            )
            .unwrap();
        assert_latest_seq(&service, matter, 4);
        let current = service
            .matter_read(SCOPE, &json!({"matterId": matter}))
            .unwrap();
        service
            .matter_resolve(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-seq-done","expectedRevision":current["revision"],"outcome":"done","summary":"Accepted."}),
            )
            .unwrap();
        assert_latest_seq(&service, matter, 5);
        let incremental = service.collaboration_events(SCOPE, matter, 3, 50).unwrap();
        let seqs: Vec<_> = incremental["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["seq"].as_i64().unwrap())
            .collect();
        assert_eq!(seqs, vec![4, 5]);
        assert!(
            service.collaboration_events(SCOPE, matter, 5, 50).unwrap()["events"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn report_and_spec_previews_are_opt_in_and_cut_on_utf8_boundaries() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = dispatch(&service, "op-preview", "Specification.\n");
        let matter = opened["matterId"].as_str().unwrap();
        let prefix = "a".repeat(MATTER_PREVIEW_BYTES as usize - 1);
        let report = format!("{prefix}测\n");
        service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-submit-preview","shortSummary":"Ready.","reportBody":report}),
                false,
            )
            .unwrap();
        let without = service
            .matter_read(SCOPE, &json!({"matterId":matter}))
            .unwrap();
        assert!(without.get("reportContent").is_none() && without.get("specContent").is_none());
        let with = service
            .matter_read(
                SCOPE,
                &json!({"matterId":matter,"includeReport":true,"includeSpec":true}),
            )
            .unwrap();
        assert_eq!(with["reportContent"], prefix);
        assert_eq!(with["reportBytes"], report.len());
        assert_eq!(with["reportTruncated"], true);
        assert!(
            with["specContent"]
                .as_str()
                .unwrap()
                .ends_with("Specification.\n")
        );
        assert_eq!(with["specTruncated"], false);
        let mut completed = json!({
            "workspaceId": SCOPE,
            "sessionId": opened["runId"],
            "delegationOrigin": {"matterId": matter},
        });
        super::super::record_worker_delivery(home.path(), &mut completed, "Worker finished.");
        assert_eq!(completed["delegationOrigin"]["reportBytes"], report.len());
        let after_completion = service
            .matter_read(SCOPE, &json!({"matterId":matter,"includeReport":true}))
            .unwrap();
        assert_eq!(after_completion["reportContent"], prefix);
    }

    #[test]
    fn report_and_spec_pages_reassemble_at_utf8_boundaries_and_end_at_eof() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let heading = format!(
            "deliveryContract: \"research_report\"\n{}\n\n# Ship the bus\n\nHand the full specification to the worker.\n\n",
            super::super::contract::REPORT_FORMAT
        );
        let boundary = MATTER_PREVIEW_BYTES as usize - 2;
        let tail = format!("🦀中文{}🦀", "后续".repeat(1300));
        let spec_body = format!("{}{}", "s".repeat(boundary - heading.len()), tail);
        let spec = format!("{heading}{spec_body}");
        let report = format!("{}{tail}", "r".repeat(boundary));
        let opened = dispatch(&service, "op-paged-read", &spec_body);
        let matter = opened["matterId"].as_str().unwrap();
        service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-paged-submit","shortSummary":"Ready.","reportBody":report}),
                false,
            )
            .unwrap();
        let page = |offset| {
            service
                .matter_read(
                    SCOPE,
                    &json!({"matterId":matter,"includeReport":true,"includeSpec":true,
                        "reportOffset":offset,"specOffset":offset}),
                )
                .unwrap()
        };
        let first = page(0);
        let next = first["reportNextOffset"].as_u64().unwrap();
        assert_eq!(next, boundary as u64);
        assert_eq!(first["specNextOffset"], next);
        let second = page(next);
        let mid_emoji = page(next + 1);
        let mid_chinese = page(next + 5);
        for (kind, original) in [("report", report), ("spec", spec)] {
            let content = format!("{kind}Content");
            let next_offset = format!("{kind}NextOffset");
            let offset = format!("{kind}Offset");
            let truncated = format!("{kind}Truncated");
            assert_eq!(first[&offset], 0);
            assert_eq!(first[&truncated], true);
            assert_eq!(second[&offset], next);
            assert_eq!(second[&truncated], false);
            assert!(second[&next_offset].is_null());
            assert_eq!(
                [
                    first[&content].as_str().unwrap(),
                    second[&content].as_str().unwrap()
                ]
                .concat()
                .as_bytes(),
                original.as_bytes()
            );
            assert_eq!(mid_emoji[&offset], next + 4);
            assert_eq!(mid_emoji[&content], &original[(next + 4) as usize..]);
            assert_eq!(mid_chinese[&offset], next + 7);
            assert_eq!(mid_chinese[&content], &original[(next + 7) as usize..]);
            let bytes = original.len() as u64;
            for at in [
                bytes - 3,
                bytes - 2,
                bytes - 1,
                bytes,
                bytes + 7,
                999999,
                u64::MAX,
            ] {
                let empty = page(at);
                assert_eq!(empty[&content], "");
                assert_eq!(empty[&offset], bytes);
                assert_eq!(empty[&truncated], false);
                assert!(empty[&next_offset].is_null());
            }
        }
    }

    #[test]
    fn report_versions_stay_immutable_and_the_latest_pointer_follows_the_newest_run() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = dispatch(&service, "op-version", "Specification.\n");
        let matter = opened["matterId"].as_str().unwrap();
        let run = opened["runId"].as_str().unwrap();
        service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-v1","runId":run,"shortSummary":"First.","reportBody":"version one\n"}),
                false,
            )
            .unwrap();
        let first = service
            .read_collaboration_artifact(
                SCOPE,
                matter,
                &format!("runs/{run}/report.v1.md"),
                0,
                4096,
            )
            .unwrap();
        assert_eq!(first["text"], "version one\n");
        let revision = service
            .matter_read(SCOPE, &json!({"matterId": matter}))
            .unwrap();
        service
            .request_revision(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-v-revise","expectedRevision":revision["revision"],"body":"Need a second pass.","mustFix":["name the check"]}),
            )
            .unwrap();
        let second = service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-v2","runId":run,"shortSummary":"Second.","reportBody":"version two\n"}),
                false,
            )
            .unwrap();
        assert!(
            second["reportArtifact"]["relativePath"]
                .as_str()
                .unwrap()
                .ends_with("report.v2.md")
        );
        let preserved = service
            .read_collaboration_artifact(
                SCOPE,
                matter,
                &format!("runs/{run}/report.v1.md"),
                0,
                4096,
            )
            .unwrap();
        assert_eq!(preserved["text"], "version one\n");
        let detail = service.get(SCOPE, matter, &DetailPage::default()).unwrap();
        assert_eq!(
            detail["matter"]["latestReportArtifact"]["sha256"],
            second["reportArtifact"]["sha256"]
        );
        assert_eq!(
            detail["matter"]["latestReportArtifact"]["relativePath"],
            second["reportArtifact"]["relativePath"]
        );
        let handed = service
            .matter_handoff_run(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-v-handoff","brief":"Next engine.\n"}),
            )
            .unwrap();
        let next = handed["runId"].as_str().unwrap();
        let third = service
            .matter_submit(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-v3","runId":next,"shortSummary":"Handoff.","reportBody":"run two report\n"}),
                false,
            )
            .unwrap();
        for reader in [
            service.get(SCOPE, matter, &DetailPage::default()).unwrap()["matter"].clone(),
            service.list(SCOPE, &ListPage::default()).unwrap()["active"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["matterId"] == matter)
                .unwrap()
                .clone(),
            service
                .matter_read(SCOPE, &json!({"matterId": matter}))
                .unwrap(),
        ] {
            assert_eq!(
                reader["latestReportArtifact"]["relativePath"],
                third["reportArtifact"]["relativePath"]
            );
            assert_eq!(
                reader["latestReportArtifact"]["sha256"],
                third["reportArtifact"]["sha256"]
            );
            assert_eq!(
                reader["latestDiffArtifact"]["sha256"],
                third["diffArtifact"]["sha256"]
            );
            assert!(
                reader["latestDiffArtifact"]["relativePath"]
                    .as_str()
                    .unwrap()
                    .contains(next)
            );
        }
    }

    #[test]
    fn guarded_submission_retries_partial_write_and_rejects_stale_authority() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = dispatch(&service, "guarded-submit", "Fixture specification.");
        let matter = opened["matterId"].as_str().unwrap();
        let run = opened["runId"].as_str().unwrap();
        let token = opened["leaseToken"].as_i64().unwrap();
        service
            .store
            .write(SCOPE, |tx| {
                tx.link_run(
                    matter,
                    run,
                    0,
                    &run_document("write", "running", "running", run, run),
                )
            })
            .unwrap();
        let files = MatterFiles::new(home.path());
        let args = json!({"matterId":matter,"runId":run,"operationId":"explicit-work",
            "shortSummary":"Fixture done","reportBody":"Complete fixture report.\n"});
        let plan = json!({"conversationId":run,"delegationOrigin":{"workspaceId":SCOPE,"matterId":matter,"sessionId":run}});
        let question = service
            .matter_post_with_authority(
                SCOPE,
                &json!({
                    "matterId":matter,"operationId":"bound-question","kind":"question",
                    "authorRole":"worker","body":"Which case should we cover?"
                }),
                "worker",
                Some((run, 0, token)),
            )
            .unwrap();
        assert_eq!(
            auto_submit_external_bound(
                home.path(),
                &plan,
                "Waiting for your reply.",
                Some((SCOPE, token))
            )
            .unwrap(),
            ExternalDelivery::WaitingForReply(question["eventId"].as_str().unwrap().to_owned())
        );
        assert_eq!(
            service
                .store
                .max_artifact_version(SCOPE, matter, "report", run)
                .unwrap(),
            0
        );
        assert!(
            service
                .submit_worker_delivery("other-scope", &args, 0, Some(token), false)
                .is_err()
        );
        assert!(
            service
                .submit_worker_delivery(SCOPE, &args, 1, Some(token), false)
                .is_err()
        );
        let diff = files
            .managed_path(matter, &format!("runs/{run}/diff.json"))
            .unwrap();
        std::fs::create_dir(&diff).unwrap();
        assert!(
            service
                .submit_worker_delivery(SCOPE, &args, 0, Some(token), false)
                .is_err()
        );
        assert_eq!(
            service
                .store
                .max_artifact_version(SCOPE, matter, "report", run)
                .unwrap(),
            0
        );
        std::fs::remove_dir(diff).unwrap();
        let first = service
            .submit_worker_delivery(SCOPE, &args, 0, Some(token), false)
            .unwrap();
        assert_eq!(first["reportVersion"], 1);
        assert_eq!(
            first["reportSha256"],
            crate::sha256_hex(b"Complete fixture report.\n")
        );
        assert_eq!(
            service
                .submit_worker_delivery(SCOPE, &args, 0, Some(token), false)
                .unwrap()["deduped"],
            true
        );
        assert_eq!(
            auto_submit_external_bound(
                home.path(),
                &plan,
                "Do not duplicate",
                Some((SCOPE, token))
            )
            .unwrap(),
            ExternalDelivery::Submitted
        );
        assert_eq!(
            service
                .store
                .max_artifact_version(SCOPE, matter, "report", run)
                .unwrap(),
            1
        );
        service
            .store
            .release_run_lease(SCOPE, run, token, now_ms())
            .unwrap();
        assert!(
            service
                .submit_worker_delivery(SCOPE, &args, 0, Some(token), false)
                .is_err()
        );
    }

    #[test]
    fn bound_worker_spec_pages_reassemble_the_exact_registered_revision() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = dispatch(&service, "bound-pages", &"设计🙂 fixture\n".repeat(4300));
        let matter = opened["matterId"].as_str().unwrap();
        let spec =
            crate::matter::spec_files::WorkerSpecification::load(home.path(), SCOPE, matter, 1)
                .unwrap();
        let digest = spec.artifact.sha256.clone();
        assert!(spec.mcp_prompt(true).contains("include_spec"));
        assert!(!spec.mcp_prompt(true).contains("read_file"));
        assert!(matches!(
            spec.inline_prompt(home.path()),
            Err("matter_worker_spec_mcp_required")
        ));
        let mut offset = 0;
        let mut text = String::new();
        let mut pages = 0;
        loop {
            let page = service
                .matter_read_bound(
                    SCOPE,
                    &json!({"matterId":matter,"includeSpec":true,"specOffset":offset}),
                    Some(&(1, digest.clone())),
                )
                .unwrap();
            assert_eq!(page["specOffset"], offset);
            text.push_str(page["specContent"].as_str().unwrap());
            pages += 1;
            let Some(next) = page["specNextOffset"].as_u64() else {
                break;
            };
            assert!(next > offset);
            offset = next;
        }
        assert!(pages > 1);
        assert_eq!(crate::sha256_hex(text.as_bytes()), digest);
        assert!(
            service
                .matter_read_bound(
                    SCOPE,
                    &json!({"matterId":matter,"includeSpec":true}),
                    Some(&(2, digest))
                )
                .is_err()
        );
    }

    #[test]
    fn external_stub_is_quarantined_and_submission_waits_for_protocol_success() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "owner", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(repo.path(), None).unwrap();
        let scope = &entry.workspace_id;
        host.ensure_lease(scope).unwrap();
        let service = MatterService::new(home.path());
        let opened=service.dispatch_supervised(host.supervisor(),&LiveDispatch{
            scope,workspace:repo.path(),conversation_id:&host.logical_main(&profile).unwrap(),anchors:&["input".to_owned()],holds_lease:true
        },&json!({"operationId":"stub-check","title":"Verify external report","goal":"Check the protocol","doneMeans":"Checked",
            "deliveryContract":"research_report","specBody":"Spec.","isolation":"none"})).unwrap();
        let id = opened["matterId"].as_str().unwrap();
        let run = opened["runId"].as_str().unwrap();
        host.supervisor().promote_queued(scope, true).unwrap();
        let plan = host.supervisor().find_plan_by_session(scope, run).unwrap();
        let launch = service
            .store
            .read(scope, |r| {
                r.unwrap().preflight_worker(
                    profile.registration_id.as_deref().unwrap(),
                    id,
                    plan["planId"].as_str().unwrap(),
                    run,
                    0,
                    1,
                )
            })
            .unwrap();
        let token = admit_external_run(
            home.path(),
            scope,
            id,
            run,
            repo.path(),
            None,
            Some(&launch),
        )
        .unwrap()
        .unwrap();
        let mut stub = String::from("⚠ NOT_FOUND (code 404)");
        stub.push_str(&" ".repeat(59 - stub.len()));
        let publish =
            |body: &str| auto_submit_external_bound(home.path(), &plan, body, Some((scope, token)));
        assert!(matches!(
            publish(&stub),
            Err(MatterError::Rejected("error_stub_rejected"))
        ));
        let other = crate::NativeProjectHost::new(home.path(), "other", Some(1)).unwrap();
        assert!(
            service
                .read_isolated_output(&other, scope, id, run, 0)
                .is_err()
        );
        host.ensure_lease(scope).unwrap();
        assert_eq!(
            service
                .read_isolated_output(&host, scope, id, run, 0)
                .unwrap()["body"],
            stub
        );
        assert!(
            service
                .read_isolated_output(&host, scope, "other", run, 0)
                .is_err()
        );
        assert!(
            service
                .read_isolated_output(&host, scope, id, run, 1)
                .is_err()
        );
        let args = json!({"matterId":id,"runId":run,"operationId":"explicit-report","shortSummary":"Checked","reportBody":"Fixed HTTP 404. Evidence: route test passed."});
        assert_eq!(
            service
                .stage_worker_delivery(scope, &args, 0, token)
                .unwrap()["pending"],
            true
        );
        assert_eq!(
            service
                .stage_worker_delivery(scope, &args, 0, token)
                .unwrap()["deduped"],
            true
        );
        assert_eq!(
            service
                .store
                .max_artifact_version(scope, id, "report", run)
                .unwrap(),
            0
        );
        assert_eq!(
            publish("Late terminal").unwrap(),
            ExternalDelivery::Submitted
        );
        assert_eq!(
            publish("Late duplicate").unwrap(),
            ExternalDelivery::Submitted
        );
        assert_eq!(
            service
                .store
                .max_artifact_version(scope, id, "report", run)
                .unwrap(),
            1
        );
        let file = MatterFiles::new(home.path())
            .read_artifact_slice(id, &format!("runs/{run}/report.md"), 0, 1024)
            .unwrap();
        assert_eq!(file.bytes, args["reportBody"].as_str().unwrap().as_bytes());
    }

    #[test]
    fn auto_submit_uses_supervisor_nested_scope_and_does_not_duplicate() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::fixture(home.path(), SCOPE);
        let opened = dispatch(&service, "op-canonical", "Specification.\n");
        let matter = opened["matterId"].as_str().unwrap();
        let run = opened["runId"].as_str().unwrap();
        let plan = json!({
            "sessionId": run,
            "delegationOrigin": {"matterId": matter, "workspaceId": SCOPE}
        });
        auto_submit_external(home.path(), &plan, "Engine finished.\n").unwrap();
        auto_submit_external(home.path(), &plan, "Engine finished again.\n").unwrap();
        let submissions = |service: &MatterService| {
            service.collaboration_events(SCOPE, matter, 0, 50).unwrap()["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|event| event["kind"] == "submission")
                .count()
        };
        assert_eq!(submissions(&service), 1);
        let explicit = dispatch(&service, "op-canonical-explicit", "Specification.\n");
        let explicit_matter = explicit["matterId"].as_str().unwrap();
        let explicit_run = explicit["runId"].as_str().unwrap();
        service
            .matter_submit(
                SCOPE,
                &json!({"matterId":explicit_matter,"operationId":"op-already","runId":explicit_run,"shortSummary":"Submitted.","reportBody":"Submitted.\n"}),
                false,
            )
            .unwrap();
        auto_submit_external(
            home.path(),
            &json!({"workspaceId":SCOPE,"sessionId":explicit_run,"delegationOrigin":{"matterId":explicit_matter}}),
            "Should not duplicate.\n",
        )
        .unwrap();
        let report = MatterFiles::new(home.path())
            .managed_path(explicit_matter, &format!("runs/{explicit_run}/report.md"))
            .unwrap();
        let report = std::fs::read_to_string(report).unwrap();
        assert!(report.contains("Submitted."));
        assert!(!report.contains("Should not duplicate"));
        let count = service
            .collaboration_events(SCOPE, explicit_matter, 0, 50)
            .unwrap()["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["kind"] == "submission")
            .count();
        assert_eq!(count, 1);
    }
}
