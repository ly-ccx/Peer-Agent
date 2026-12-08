//! ADR 159 collaboration primitives. Files stay on disk; SQLite stores pointers,
//! events and run leases. Document and input failures stay recoverable.

use super::spec_files::validate_artifact_text;
use super::*;
use crate::worktree::GoalWorktreeAdapter;
use peer_store::{
    MatterFiles, WrittenArtifact,
    matter::{MatterArtifactRecord, MatterEventDraft, MatterEventRow, MatterStoreError},
};
use std::{
    fs,
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

const HANDOFF_PACK_LIMIT: usize = 8192;

struct CollaborationEvent<'a> {
    kind: &'a str,
    role: &'a str,
    author: &'a str,
    run_id: Option<String>,
    reply_to: Option<String>,
    blocking: bool,
    body: &'a str,
    payload: Value,
    artifact_path: Option<String>,
    artifact_sha: Option<String>,
    event_id: &'a str,
}

pub(crate) enum ResumeChoice {
    Fresh,
    Continue(String),
    Degrade {
        spec_path: String,
        spec_sha256: String,
        events: String,
    },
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
        let request = self.dispatch_request(args)?;
        let fingerprint = json!({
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
        if let Some(receipt) = self.replay(scope, request.operation_id, &fingerprint)? {
            return Ok(receipt);
        }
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
        let session_id = format!("s-{run_id}");
        let files = MatterFiles::new(&self.home);
        let spec = render_spec(&request);
        let written = files.write_spec(&matter_id, 1, &spec).map_err(file_error)?;
        self.register(scope, &matter_id, "spec", "", 1, &written)?;
        let worktree = request
            .target_repo
            .filter(|path| Path::new(path).is_dir())
            .map(str::to_owned);
        let execution_mode = if request.workspace_mode == "read_only" {
            "read_only_research"
        } else {
            "write"
        };
        let mut meta = json!({
            "runId": run_id,
            "sessionId": session_id,
            "epoch": 0,
            "executionMode": execution_mode,
            "closed": false,
            "unknownOutcome": false,
            "externalSessionAlive": true,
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
            doc["status"] = json!("in_progress");
            doc["activeRunId"] = json!(run_id);
            doc.as_object_mut().ok_or_else(invalid)?.remove("waiting");
            tx.link_run(
                &matter_id,
                &session_id,
                0,
                &run_document(execution_mode, "running", "running", &session_id),
            )?;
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
        let id = required_text(args, "matterId")?;
        let after = args["afterSeq"].as_i64().unwrap_or(0).max(0);
        let limit = args["limit"].as_u64().unwrap_or(50).clamp(1, 200) as u32;
        let detail = self.get(scope, id, &DetailPage::default())?;
        let events = self.collaboration_events(scope, id, after, limit)?;
        let matter = &detail["matter"];
        Ok(json!({
            "ok": true,
            "matterId": id,
            "lifecycleState": matter["lifecycleState"],
            "waitingOn": matter.get("waitingOn").cloned().unwrap_or(Value::Null),
            "status": matter["status"],
            "revision": matter["revision"],
            "briefRevision": matter["briefRevision"],
            "activeRun": detail["runs"].get(0).cloned().unwrap_or(Value::Null),
            "events": events["events"],
            "latestSeq": events["latestSeq"],
            "specArtifact": matter.get("specArtifact").cloned().unwrap_or(Value::Null),
            "latestReportArtifact": matter.get("latestReportArtifact").cloned().unwrap_or(Value::Null),
            "latestDiffArtifact": matter.get("latestDiffArtifact").cloned().unwrap_or(Value::Null),
            "diffSummary": matter.get("diffSummary").cloned().unwrap_or(Value::Null),
            "readHint": "Use read_file on the artifact path. This reply does not inline spec.md or report.md.",
        }))
    }

    pub fn matter_post(&self, scope: &str, args: &Value, default_role: &str) -> Result<Value> {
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
            return Ok(receipt);
        }
        let expected = args["expectedRevision"].as_u64();
        let doc = self.store.read(scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?.get(id)
        })?;
        if let Some(revision) = expected
            && doc["revision"].as_u64() != Some(revision)
        {
            return Err(MatterError::Store(MatterStoreError::RevisionConflict {
                revision: doc["revision"].as_u64().unwrap_or_default(),
                brief_revision: doc["briefRevision"].as_u64().unwrap_or_default(),
            }));
        }
        let run_id = self.active_run_id(scope, id)?;
        if role == "worker"
            && run_id
                .as_deref()
                .is_some_and(|run| self.run_closed(id, run))
        {
            return Err(MatterError::Rejected("RUN_CLOSED"));
        }
        let reply_to = args["replyTo"].as_str().map(str::to_owned);
        if kind == "reply" && reply_to.is_none() {
            return Err(invalid());
        }
        let blocking = match kind {
            "progress" | "reply" | "revision_request" => false,
            "question" => args["blocking"].as_bool().unwrap_or(true),
            _ => true,
        };
        let (artifact_path, artifact_sha) = self.spill_detail(scope, id, operation, args)?;
        let mut payload = json!({
            "options": args["options"],
            "recommended": args["recommended"],
            "refs": args["refs"],
            "mustFix": args["mustFix"],
            "blocking": blocking,
        });
        if kind == "reply" || kind == "revision_request" {
            payload["resume"] = json!(true);
            if let Some(run) = &run_id {
                payload["runId"] = json!(run);
                if let Some(session) = self.meta(id, run)["externalSessionRef"].as_str() {
                    payload["externalSessionRef"] = json!(session);
                }
            }
        }
        let event = self.append_event(
            scope,
            id,
            CollaborationEvent {
                kind,
                role,
                author: role,
                run_id: run_id.clone(),
                reply_to,
                blocking,
                body,
                payload,
                artifact_path,
                artifact_sha,
                event_id: &event_id(operation, "post"),
            },
        )?;
        self.with_doc(scope, id, |tx, doc| {
            doc["latestSeq"] = json!(event.seq);
            if kind == "needs_you" && !doc["needsYouDecision"].is_object() {
                doc["needsYou"] = json!(true);
            }
            if kind == "revision_request" {
                doc["status"] = json!("in_progress");
                doc.as_object_mut().ok_or_else(invalid)?.remove("waiting");
                if let Some(run) = &run_id {
                    let mut meta = self.meta(id, run);
                    meta["closed"] = json!(false);
                    let session = meta["sessionId"].as_str().unwrap_or(run);
                    let mode = meta["executionMode"].as_str().unwrap_or("write");
                    tx.link_run(
                        id,
                        session,
                        meta["epoch"].as_u64().unwrap_or(0),
                        &run_document(mode, "running", "running", session),
                    )?;
                    let files = MatterFiles::new(&self.home);
                    files
                        .write_run_meta(id, run, &meta.to_string())
                        .map_err(file_error)?;
                }
            }
            Ok(())
        })?;
        let detail = self.get(scope, id, &DetailPage::default())?;
        self.remember(
            scope,
            operation,
            &fingerprint,
            json!({
                "ok": true,
                "deduped": false,
                "matterId": id,
                "eventId": event.event_id,
                "seq": event.seq,
                "lifecycleState": detail["matter"]["lifecycleState"],
                "waitingOn": detail["matter"].get("waitingOn").cloned().unwrap_or(Value::Null),
                "revision": detail["matter"]["revision"],
            }),
        )
    }

    pub fn matter_submit(&self, scope: &str, args: &Value, auto: bool) -> Result<Value> {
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
        let report = files
            .write_run_report(id, &run_id, 1, report_body)
            .map_err(file_error)?;
        self.register(scope, id, "report", &run_id, 1, &report)?;
        let meta = self.meta(id, &run_id);
        let diff = self.collect_diff(&meta);
        let diff_text = serde_json::to_string(&diff).map_err(|_| invalid())?;
        let diff_file = files
            .write_run_diff(id, &run_id, &diff_text)
            .map_err(file_error)?;
        self.register(scope, id, "diff", &run_id, 1, &diff_file)?;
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
                artifact_path: Some(report.relative_path.clone()),
                artifact_sha: Some(report.sha256.clone()),
                event_id: &event_id(operation, "submit"),
            },
        )?;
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
                    &run_document(mode, "running", "result_ready", session),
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
                "reportArtifact": pointer("report", &report),
                "diffArtifact": pointer("diff", &diff_file),
                "diffSummary": diff_summary,
            }),
        )
    }

    pub fn matter_resolve(&self, scope: &str, args: &Value) -> Result<Value> {
        let id = required_text(args, "matterId")?;
        let operation = required_text(args, "operationId")?;
        validate_key(operation)?;
        let outcome = required_text(args, "outcome")?;
        let summary = required_text(args, "summary")?;
        validate_text(summary, MAX_TEXT)?;
        let expected = args["expectedRevision"].as_u64().ok_or_else(invalid)?;
        let cleanup = args["cleanupWorktree"].as_bool().unwrap_or(false);
        let fingerprint = json!(["resolve", id, expected, outcome, summary, cleanup]);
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
        self.with_doc(scope, id, |_tx, doc| {
            doc.as_object_mut().ok_or_else(invalid)?.remove("waiting");
            doc["needsYou"] = json!(false);
            doc["cancelSettling"] = json!(false);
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
        let cleanup_receipt = if cleanup {
            self.cleanup_worktree(id, run_id.as_deref())
        } else {
            json!({"cleaned": false})
        };
        let detail = self.get(scope, id, &DetailPage::default())?;
        self.remember(
            scope,
            operation,
            &fingerprint,
            json!({
                "ok": true,
                "deduped": false,
                "matterId": id,
                "lifecycleState": detail["matter"]["lifecycleState"],
                "status": detail["matter"]["status"],
                "revision": detail["matter"]["revision"],
                "worktree": cleanup_receipt,
            }),
        )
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
        let fingerprint = json!(["handoff", id, brief]);
        if let Some(receipt) = self.replay(scope, operation, &fingerprint)? {
            return Ok(receipt);
        }
        let previous = self.active_run_id(scope, id)?;
        if let Some(previous) = &previous {
            let mut meta = self.meta(id, previous);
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
        let session_id = format!("s-{run_id}");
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
        let meta = json!({
            "runId": run_id,
            "sessionId": session_id,
            "epoch": 0,
            "executionMode": "write",
            "closed": false,
            "unknownOutcome": false,
            "externalSessionAlive": true,
            "previousRunId": previous,
        });
        files
            .write_run_meta(id, &run_id, &meta.to_string())
            .map_err(file_error)?;
        self.with_doc(scope, id, |tx, doc| {
            doc["status"] = json!("in_progress");
            doc["activeRunId"] = json!(run_id);
            tx.link_run(
                id,
                &session_id,
                0,
                &run_document("write", "running", "running", &session_id),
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
        let latest = self
            .store
            .list_matter_events(scope, id, 0, 1)
            .ok()
            .and_then(|rows| rows.last().map(|row| row.seq))
            .unwrap_or(0);
        let detail = self.get(scope, id, &DetailPage::default()).ok();
        Ok(json!({
            "ok": true,
            "version": VERSION,
            "matterId": id,
            "latestSeq": detail.as_ref().and_then(|row| row["matter"]["latestSeq"].as_i64()).unwrap_or(latest),
            "lifecycleState": detail.as_ref().map(|row| row["matter"]["lifecycleState"].clone()).unwrap_or(Value::Null),
            "events": rows.iter().map(event_json).collect::<Vec<_>>(),
        }))
    }

    pub fn request_revision(&self, scope: &str, args: &Value) -> Result<Value> {
        let mut args = args.clone();
        args["kind"] = json!("revision_request");
        args["authorRole"] = json!("parent_bot");
        if args["body"].is_null() {
            return Err(invalid());
        }
        self.matter_post(scope, &args, "parent_bot")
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
        let workspace_mode = args["workspaceMode"].as_str().unwrap_or("worktree");
        if !matches!(workspace_mode, "worktree" | "read_only") {
            return Err(invalid());
        }
        if let Some(instruction) = args["instruction"].as_str() {
            validate_artifact_text(instruction, "instruction")?;
        }
        Ok(DispatchRequest {
            operation_id,
            title,
            goal,
            constraints,
            done_means,
            spec_body,
            instruction: args["instruction"].as_str(),
            workspace_mode,
            target_repo: args["targetRepo"].as_str(),
            base_ref: args["baseRef"].as_str(),
            base_sha: args["baseSha"].as_str(),
        })
    }

    fn spill_detail(
        &self,
        scope: &str,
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
        self.register(scope, matter_id, "context", "", 1, &written)?;
        Ok((Some(written.relative_path), Some(written.sha256)))
    }

    fn collect_diff(&self, meta: &Value) -> crate::worktree::StructuredWorktreeDiff {
        let Some(path) = meta["worktree"].as_str() else {
            return crate::worktree::StructuredWorktreeDiff::unavailable("", "no_worktree");
        };
        let base = meta["baseSha"].as_str().unwrap_or("");
        GoalWorktreeAdapter::new(&self.home, None).collect_structured_diff(Path::new(path), base)
    }

    fn cleanup_worktree(&self, matter_id: &str, run_id: Option<&str>) -> Value {
        let Some(run_id) = run_id else {
            return json!({"cleaned": false, "reason": "no_run"});
        };
        let Some(path) = self.meta(matter_id, run_id)["worktree"]
            .as_str()
            .map(str::to_owned)
        else {
            return json!({"cleaned": false, "reason": "no_worktree"});
        };
        let path = Path::new(&path);
        let (Ok(home), Ok(canonical)) = (self.home.canonicalize(), path.canonicalize()) else {
            return json!({
                "cleaned": false,
                "reason": "unavailable",
                "message": "The worktree path could not be checked, so it was kept.",
            });
        };
        if !canonical.starts_with(&home) || canonical == home {
            return json!({
                "cleaned": false,
                "reason": "outside_home",
                "message": "The worktree is outside the data home, so it was kept.",
            });
        }
        let output = Command::new("git")
            .arg("-C")
            .arg(&canonical)
            .args(["status", "--porcelain"])
            .output();
        match output {
            Ok(output) if output.status.success() && output.stdout.is_empty() => {
                if fs::remove_dir_all(&canonical).is_ok() {
                    json!({"cleaned": true})
                } else {
                    json!({
                        "cleaned": false,
                        "reason": "remove_failed",
                        "message": "The clean worktree could not be removed, so it was kept.",
                    })
                }
            }
            Ok(output) if output.status.success() => json!({
                "cleaned": false,
                "reason": "dirty_worktree",
                "message": "The worktree has uncommitted changes, so it was kept.",
            }),
            _ => json!({
                "cleaned": false,
                "reason": "not_a_git_worktree",
                "message": "The path is not a git worktree, so it was kept.",
            }),
        }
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

    fn meta(&self, matter_id: &str, run_id: &str) -> Value {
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
        let row = self.store.append_matter_event(
            scope,
            matter_id,
            MatterEventDraft {
                event_id: event.event_id.to_owned(),
                kind: event.kind.to_owned(),
                author_role: event.role.to_owned(),
                author_id: event.author.to_owned(),
                run_id: event.run_id,
                reply_to_event_id: event.reply_to,
                blocking: event.blocking,
                body: event.body.to_owned(),
                payload_json: event.payload.to_string(),
                artifact_path: event.artifact_path.clone(),
                artifact_sha256: event.artifact_sha.clone(),
                created_at: now(),
            },
        )?;
        let line = serde_json::to_string(&event_json(&row)).unwrap_or_default();
        if !line.is_empty() && !line.contains('\n') {
            let _ = MatterFiles::new(&self.home).append_thread_mirror(matter_id, &line);
        }
        Ok(row)
    }

    fn find_event(
        &self,
        scope: &str,
        matter_id: &str,
        event_id: &str,
    ) -> Result<Option<MatterEventRow>> {
        let mut after = 0_i64;
        for _ in 0..20 {
            let page = self
                .store
                .list_matter_events(scope, matter_id, after, 100)?;
            if page.is_empty() {
                return Ok(None);
            }
            if let Some(found) = page.iter().find(|row| row.event_id == event_id).cloned() {
                return Ok(Some(found));
            }
            after = page.last().map(|row| row.seq).unwrap_or(after);
        }
        Ok(None)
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

pub(crate) fn external_resume(
    home: &Path,
    scope: &str,
    matter_id: &str,
    run_id: &str,
) -> Result<ResumeChoice> {
    let service = MatterService::new(home);
    let meta = service.meta(matter_id, run_id);
    if meta["unknownOutcome"] == true {
        return Ok(ResumeChoice::RefuseUnknown);
    }
    match meta["externalSessionRef"].as_str() {
        Some(session) if !session.is_empty() && meta["externalSessionAlive"] != false => {
            Ok(ResumeChoice::Continue(session.to_owned()))
        }
        Some(session) if !session.is_empty() => {
            let spec = service.artifact_for_home(matter_id);
            Ok(ResumeChoice::Degrade {
                spec_path: spec.0,
                spec_sha256: spec.1,
                events: event_digest(&service, scope, matter_id),
            })
        }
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

impl MatterService {
    pub(crate) fn reclaim_expired_run_leases(&self) -> u64 {
        if !self
            .home
            .join(peer_store::matter::MATTER_DATABASE)
            .is_file()
        {
            return 0;
        }
        self.store.reclaim_expired_run_leases(now_ms()).unwrap_or(0)
    }

    fn artifact_for_home(&self, matter_id: &str) -> (String, String) {
        let files = MatterFiles::new(&self.home);
        let path = "spec.md";
        let sha = files
            .read_artifact_slice(matter_id, path, 0, peer_store::MAX_MATTER_ARTIFACT_BYTES)
            .ok()
            .map(|slice| crate::sha256_hex(&slice.bytes))
            .unwrap_or_default();
        (path.to_owned(), sha)
    }
}

pub(crate) fn admit_external_run(
    home: &Path,
    scope: &str,
    matter_id: &str,
    run_id: &str,
    worktree: &Path,
) -> Result<Option<i64>> {
    if !valid_run_token(run_id) {
        return Ok(None);
    }
    let service = MatterService::new(home);
    match service
        .store
        .acquire_run_lease(scope, matter_id, run_id, now_ms())
    {
        Ok(lease) => {
            let mut meta = service.meta(matter_id, run_id);
            meta["leaseToken"] = json!(lease.fencing_token);
            meta["worktree"] = json!(worktree);
            let _ = MatterFiles::new(home).write_run_meta(matter_id, run_id, &meta.to_string());
            Ok(Some(lease.fencing_token))
        }
        Err(MatterStoreError::NotFound) => Ok(None),
        Err(MatterStoreError::SessionOwned) => {
            Ok(service.meta(matter_id, run_id)["leaseToken"].as_i64())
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

pub(crate) fn release_external_lease(
    home: &Path,
    scope: &str,
    matter_id: &str,
    run_id: &str,
) -> Result<()> {
    let service = MatterService::new(home);
    if let Some(token) = service.meta(matter_id, run_id)["leaseToken"].as_i64() {
        service
            .store
            .release_run_lease(scope, run_id, token, now_ms())?;
    }
    Ok(())
}

pub(crate) fn remember_external_session(
    home: &Path,
    matter_id: &str,
    run_id: &str,
    session_ref: &str,
) -> Result<()> {
    if session_ref.is_empty() || !valid_run_token(run_id) {
        return Ok(());
    }
    let service = MatterService::new(home);
    let mut meta = service.meta(matter_id, run_id);
    meta["externalSessionRef"] = json!(session_ref);
    meta["externalSessionAlive"] = json!(true);
    MatterFiles::new(home)
        .write_run_meta(matter_id, run_id, &meta.to_string())
        .map_err(file_error)?;
    Ok(())
}

pub(crate) fn auto_submit_external(home: &Path, plan: &Value, output: &str) -> Result<()> {
    let Some(matter_id) = plan["delegationOrigin"]["matterId"].as_str() else {
        return Ok(());
    };
    let Some(scope) = plan["workspaceId"].as_str() else {
        return Ok(());
    };
    let Some(run_id) = plan["delegationOrigin"]["sessionId"].as_str() else {
        return Ok(());
    };
    let service = MatterService::new(home);
    let existing = service
        .store
        .list_matter_events(scope, matter_id, 0, 200)
        .unwrap_or_default();
    if existing
        .iter()
        .any(|row| row.kind == "submission" && row.run_id.as_deref() == Some(run_id))
    {
        return Ok(());
    }
    let body = if output.trim().is_empty() {
        "External engine exited without matter_submit."
    } else {
        output
    };
    let operation = format!("auto-{}", &crate::sha256_hex(run_id.as_bytes())[..32]);
    service.matter_submit(
        scope,
        &json!({
            "matterId": matter_id,
            "operationId": operation,
            "runId": run_id,
            "shortSummary": "External engine finished without matter_submit.",
            "reportBody": body,
        }),
        true,
    )?;
    Ok(())
}

fn render_spec(request: &DispatchRequest<'_>) -> String {
    let mut spec = format!(
        "# {}\n\n{}\n\n{}",
        request.title, request.goal, request.spec_body
    );
    if let Some(instruction) = request.instruction {
        spec.push_str("\n\n");
        spec.push_str(instruction);
    }
    spec
}

fn run_document(mode: &str, state: &str, host_status: &str, session: &str) -> Value {
    json!({
        "role": "worker",
        "executionMode": mode,
        "state": state,
        "hostStatus": host_status,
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

fn event_id(operation: &str, kind: &str) -> String {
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
            "specBody": spec,
            "workspaceMode": "worktree",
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
        let service = MatterService::new(home.path());
        let first = dispatch(&service, "op-dispatch", "Full specification.\n");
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
    fn six_state_cycle_keeps_one_run() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::new(home.path());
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
    }

    #[test]
    fn late_submit_during_cancel_settling_does_not_reopen() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::new(home.path());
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
        let service = MatterService::new(home.path());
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
    fn dirty_worktree_is_kept() {
        let home = tempfile::tempdir().unwrap();
        let worktree = home.path().join("goal-plans/worktrees/dirty");
        std::fs::create_dir_all(&worktree).unwrap();
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&worktree)
                .args(["init"])
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(worktree.join("note.txt"), b"local edit\n").unwrap();
        let service = MatterService::new(home.path());
        let mut request = args("op-dirty", "Specification.\n");
        request["targetRepo"] = json!(worktree);
        let opened = service.matter_dispatch(SCOPE, &request).unwrap();
        let matter = opened["matterId"].as_str().unwrap();
        let current = service
            .matter_read(SCOPE, &json!({"matterId": matter}))
            .unwrap();
        let resolved = service
            .matter_resolve(
                SCOPE,
                &json!({
                    "matterId": matter,
                    "operationId": "op-cancel-dirty",
                    "expectedRevision": current["revision"],
                    "outcome": "cancelled",
                    "summary": "Stop and keep the dirty tree.",
                    "cleanupWorktree": true,
                }),
            )
            .unwrap();
        assert_eq!(resolved["worktree"]["reason"], "dirty_worktree");
        assert!(worktree.join("note.txt").is_file());
        assert_eq!(resolved["lifecycleState"], "cancelled");
    }

    #[test]
    fn handoff_pack_is_a_pointer_and_the_brief_reads_back() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::new(home.path());
        let opened = dispatch(&service, "op-hand", "Original specification.\n");
        let matter = opened["matterId"].as_str().unwrap();
        let handed = service
            .matter_handoff_run(
                SCOPE,
                &json!({"matterId":matter,"operationId":"op-next","brief":"Continue from the stored spec.\n"}),
            )
            .unwrap();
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
        let service = MatterService::new(home.path());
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
        remember_external_session(home.path(), matter, run, "thread-1").unwrap();
        assert!(matches!(
            external_resume(home.path(), SCOPE, matter, run).unwrap(),
            ResumeChoice::Continue(session) if session == "thread-1"
        ));
        let mut meta = service.meta(matter, run);
        meta["externalSessionAlive"] = json!(false);
        MatterFiles::new(home.path())
            .write_run_meta(matter, run, &meta.to_string())
            .unwrap();
        assert!(matches!(
            external_resume(home.path(), SCOPE, matter, run).unwrap(),
            ResumeChoice::Degrade { .. }
        ));
        meta["unknownOutcome"] = json!(true);
        MatterFiles::new(home.path())
            .write_run_meta(matter, run, &meta.to_string())
            .unwrap();
        assert!(matches!(
            external_resume(home.path(), SCOPE, matter, run).unwrap(),
            ResumeChoice::RefuseUnknown
        ));
    }

    #[test]
    fn expired_run_lease_does_not_release_unknown_claims() {
        let home = tempfile::tempdir().unwrap();
        let service = MatterService::new(home.path());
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
}
