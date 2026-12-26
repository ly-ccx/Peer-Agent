use super::*;
use peer_store::matter::MatterGroup::{Active, Cancelled, Delivered, NeedsYou};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListPage {
    pub limit: Option<u32>,
    pub delivered_limit: Option<u32>,
    pub needs_you_cursor: Option<String>,
    pub active_cursor: Option<String>,
    pub delivered_cursor: Option<String>,
    pub cancelled_cursor: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DetailPage {
    pub after_seq: Option<u64>,
    pub activity_limit: Option<u32>,
    pub activity_cursor: Option<String>,
    pub run_offset: Option<u32>,
    pub run_limit: Option<u32>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ActivityCursor {
    scope: String,
    matter_id: String,
    snapshot_seq: u64,
    before_seq: u64,
    read_generation: String,
}

#[derive(Deserialize, Serialize)]
struct Cursor {
    scope: String,
    group: String,
    at: String,
    number: u64,
}

impl Cursor {
    fn decode(raw: Option<&str>, scope: &str, group: &str) -> Result<Option<Self>> {
        raw.map(|raw| {
            if raw.len() > 512 {
                return Err(invalid());
            }
            let cursor: Cursor = serde_json::from_str(raw).map_err(|_| invalid())?;
            if cursor.scope != scope
                || cursor.group != group
                || cursor.number == 0
                || crate::parse_iso_ms(&cursor.at).is_none()
            {
                return Err(MatterError::Rejected("INVALID_CURSOR"));
            }
            Ok(cursor)
        })
        .transpose()
    }

    fn from_row(scope: &str, group: &str, row: &Value) -> Option<String> {
        let at = if group == "delivered" {
            row["delivery"]["deliveredAt"]
                .as_str()
                .or_else(|| row["lastEffectiveChangeAt"].as_str())
        } else {
            row["lastEffectiveChangeAt"].as_str()
        };
        serde_json::to_string(&Self {
            scope: scope.to_owned(),
            group: group.to_owned(),
            at: at?.to_owned(),
            number: row["number"].as_u64()?,
        })
        .ok()
    }
}

pub(super) fn run_plan_snapshot(read: &MatterRead<'_>, scope: &str, run: &Value) -> Option<Value> {
    let plan = crate::supervisor::checkpoint::project(
        read.worker_snapshot(run["planId"].as_str()?, run["runId"].as_str()?)
            .ok()??,
    );
    let origin = &plan["delegationOrigin"];
    (origin["workspaceId"] == scope
        && origin["matterId"] == run["matterId"]
        && origin["sessionId"] == run["sessionId"]
        && origin["followUpEpoch"] == run["followUpEpoch"]
        && plan["checkpointRun"] == run["runId"])
        .then_some(plan)
}

// Only a live approval for this exact attempt can decorate a running Worker.
fn project_worker_approval(home: &std::path::Path, scope: &str, run: &mut Value) {
    if run["state"] != "running" || !run["attemptId"].is_string() {
        return;
    }
    let Ok(rows) = peer_store::ApprovalStore::new(home).list(Some(scope), None) else {
        return;
    };
    let now = crate::now_iso();
    if let Some(row) = rows.iter().find(|row| {
        let a = &row["runtimeWorker"];
        row["state"] == "open"
            && row["approvalId"].is_string()
            && a["leaseId"].is_string()
            && row["deadlineAt"].as_str().is_none_or(|d| d > now.as_str())
            && a["sessionId"] == run["sessionId"]
            && a["runId"] == run["planId"]
            && a["attemptId"] == run["attemptId"]
            && a["paramHash"].is_string()
            && a["paramHash"] == row["argsDigest"]
    }) {
        run["hostStatus"] = json!("awaiting_approval");
        run["approvalId"] = row["approvalId"].clone();
        if let Some(events) = run["workerEvents"].as_array_mut() {
            events.push(json!({"kind":"approval","approvalId":row["approvalId"]}));
        }
    }
}

fn project_run_host_status(read: &MatterRead<'_>, scope: &str, run: &mut Value) {
    let checkpoint = run_plan_snapshot(read, scope, run);
    if let Some(plan) = checkpoint.as_ref() {
        if let Some(identity) = crate::session_projection::frozen_runtime_identity(plan) {
            run["attemptId"] = identity["attemptId"].clone();
            run["runtimeIdentity"] = identity.clone();
        } else if let Some(fields) = run.as_object_mut() {
            // An unadmitted epoch has no identity. Older immutable run records
            // without a checkpoint keep their own explicit launch binding.
            fields.remove("runtimeIdentity");
        }
        let worker = &plan["delegationOrigin"]["modelSelection"]["worker"];
        for (key, field) in [("model", "modelId"), ("effort", "reasoningEffort")] {
            if let Some(v) = identity_text(&worker[field], key == "effort") {
                run[key] = json!(v);
            }
        }
    }
    let summary = summarize_run(run);
    for key in ["engine", "model", "effort"] {
        run[key] = summary[key].clone();
    }
    run["reasoningEffort"] = run["effort"].clone();
    if run["hostStatus"] == "result_ready"
        && run["resultRevision"].is_string()
        && run["acceptance"]["resultRevision"] == run["resultRevision"]
        && run["acceptance"]["acceptedAt"].is_string()
    {
        run["hostStatus"] = json!("accepted");
    }
    if run["git"]["clean"] == true
        && run["git"]["filesChanged"] == 0
        && run["git"]["baseSha"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
        && run["git"]["baseSha"] == run["git"]["headSha"]
    {
        replace_legacy_code(run);
    }
    if run["failureCode"] == "matter_delivery_persist_failed"
        && run["deliveryReasonCode"].is_null()
        && let Some(plan) = run_plan_snapshot(read, scope, run)
        && plan["delegationOrigin"]["followUpEpoch"]
            .as_u64()
            .unwrap_or(0)
            == run["followUpEpoch"].as_u64().unwrap_or(0)
    {
        for key in ["deliveryReasonCode", "deliveryReportBytes"] {
            run[key] = plan["failure"]["diagnostic"][key].clone();
        }
    }
    if (run["state"] == "blocked" || run["hostStatus"] == "blocked")
        && run["blockReason"]
            .as_str()
            .is_none_or(|reason| reason.trim().is_empty())
    {
        let plan = run_plan_snapshot(read, scope, run);
        let reason = plan.as_ref().and_then(execution::run_block_reason);
        run["blockReason"] = json!(
            reason
                .or_else(|| run["failureCode"]
                    .as_str()
                    .filter(|code| !code.trim().is_empty()))
                .unwrap_or(execution::UNKNOWN_BLOCK_REASON)
        );
    }
    if matches!(
        run["deliveryReasonCode"].as_str(),
        Some("delivery_error_suspected" | "error_stub_rejected")
    ) {
        run["deliveryValidity"] = run["deliveryReasonCode"].clone();
    }
    if matches!(
        run["hostStatus"].as_str(),
        Some("result_ready" | "verification_failed")
    ) && let Some(plan) = run_plan_snapshot(read, scope, run)
        && plan["delegationOrigin"]["followUpEpoch"]
            .as_u64()
            .unwrap_or_default()
            == run["followUpEpoch"].as_u64().unwrap_or_default()
    {
        normalize_legacy_gate(run, &plan);
        if run["verificationV2"].is_null()
            && plan["verificationV2"].is_null()
            && plan["verificationReport"].is_object()
        {
            run["legacyVerification"] = json!(crate::supervisor::gate::verdict(
                &plan["verificationReport"]
            ));
        }
    }
}

fn slice(
    home: &Path,
    read: Option<&MatterRead<'_>>,
    scope: &str,
    group: MatterGroup,
    key: &str,
    cursor: Option<&str>,
    limit: u32,
) -> Result<(Vec<Value>, Option<String>)> {
    let cursor = Cursor::decode(cursor, scope, key)?;
    let mut rows = match read {
        Some(read) => read.list(
            group,
            cursor.as_ref().map(|c| (c.at.as_str(), c.number)),
            limit + 1,
        )?,
        None => Vec::new(),
    };
    let has_next = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let next = has_next
        .then(|| Cursor::from_row(scope, key, rows.last()?))
        .flatten();
    let batch = if let Some(read) = read {
        let ids: Vec<&str> = rows
            .iter()
            .filter_map(|row| row["matterId"].as_str().filter(|s| !s.is_empty()))
            .collect();
        if ids.is_empty() {
            None
        } else {
            Some(read.list_batch_signals(&ids)?)
        }
    } else {
        None
    };
    let items = rows
        .iter()
        .map(|row| {
            let entry = row["matterId"]
                .as_str()
                .and_then(|id| batch.as_ref().and_then(|map| map.get(id)));
            row_summary_with_batch(home, scope, read, row, entry)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((items, next))
}

fn identity_text(v: &Value, effort: bool) -> Option<&str> {
    v.as_str().map(str::trim).filter(|s| {
        !s.is_empty()
            && !matches!(
                s.to_ascii_lowercase().as_str(),
                "unknown" | "null" | "n/a" | "-"
            )
            && (effort || !s.eq_ignore_ascii_case("default"))
    })
}
pub(crate) fn matter_run_engine(run: &Value) -> Option<&str> {
    [
        &run["runtimeIdentity"]["manifestId"],
        &run["runtimeIdentity"]["runRuntimeKind"],
        &run["engine"],
    ]
    .into_iter()
    .find_map(|v| identity_text(v, false))
}

fn current_failure(doc: &Value, run: &Value) -> Option<Value> {
    let id = run["runId"].as_str().filter(|s| !s.is_empty())?;
    let session = run["sessionId"].as_str().filter(|s| !s.is_empty())?;
    let epoch = run["followUpEpoch"].as_u64()?;
    if matches!(doc["status"].as_str(), Some("cancelled" | "delivered"))
        || doc["activeRunId"]
            .as_str()
            .is_some_and(|active| active != id)
        || doc["pendingHandoff"].is_object()
    {
        return None;
    }
    let code = match run["hostStatus"].as_str()? {
        "awaiting_outcome" => "execution_outcome_unknown",
        "failed" | "verification_failed" | "blocked" => run["failureReasonCode"]
            .as_str()
            .or_else(|| run["failureCode"].as_str())
            .or_else(|| run["blockReason"].as_str())
            .unwrap_or("execution_failed"),
        _ => return None,
    };
    Some(
        json!({"runId":id,"sessionId":session,"followUpEpoch":epoch,"code":code,"diagnosticId":run["diagnosticId"]}),
    )
}

pub(super) fn matter_run_live(run: &Value) -> bool {
    peer_state_kernel::is_live_run_state(run["state"].as_str(), run["hostStatus"].as_str())
}

pub(crate) fn summarize_run(run: &Value) -> Value {
    let runtime = &run["runtimeIdentity"];
    let binding = &run["deliveryBinding"];
    let mut summary = json!({
        "runId": run["runId"].as_str().or_else(|| run["sessionId"].as_str()),
        "sessionId": run["sessionId"].as_str(),
        "state": run["state"].as_str(),
        "hostStatus": run["hostStatus"].as_str(),
        "phase": run["phase"].as_str().or_else(|| binding["phase"].as_str()),
        "engine": matter_run_engine(run),
        "model": identity_text(&runtime["model"],false).or_else(||identity_text(&run["model"],false)),
        "effort": ([&runtime["effort"],&runtime["reasoningEffort"],&run["effort"]].into_iter().find_map(|v|identity_text(v,true))),
        "worktreePath": binding["worktreePath"].as_str().or_else(|| run["worktreePath"].as_str()),
        "branch": binding["branch"].as_str().or_else(|| run["git"]["taskBranch"].as_str()),
        "baseSha": binding["baseSha"].as_str().or_else(|| run["git"]["baseSha"].as_str()),
        "isolation": binding["effectiveIsolation"].as_str().or_else(|| run["git"]["isolation"].as_str()),
        "startedAt": run["startedAt"].as_str(),
        "endedAt": run["endedAt"].as_str(),
        "updatedAt": run["updatedAt"].as_str(),
        "failureStage": run["failureStage"],
        "failureReasonCode": run["failureReasonCode"],
        "deliveryReasonCode": run["deliveryReasonCode"],
        "deliveryReportBytes": run["deliveryReportBytes"],
        "failureSummary": run["failureSummary"],
        "failureCode": run["failureCode"].as_str().map(|reason| crate::runner::clip_utf8_bytes(reason, 160)),
        "blockReason": run["blockReason"].as_str().map(|reason| crate::runner::clip_utf8_bytes(reason, 160)),
        "stopReason": run["stopReason"].as_str().map(|reason| crate::runner::clip_utf8_bytes(reason, 160)),
        "verificationStatus": run["verificationStatus"].as_str(),
    });
    if let Some(fields) = summary.as_object_mut() {
        fields.retain(|_, value| !value.is_null());
    }
    summary
}

// The compatibility needsYou flag belongs to the question, not to a
// candidate disposition. Keep candidate review independent on both surfaces.
fn candidate_document(doc: &Value) -> std::borrow::Cow<'_, Value> {
    if !doc["openGateId"].is_string() {
        return std::borrow::Cow::Borrowed(doc);
    }
    let mut candidate = doc.clone();
    decision_gate::clear_marker(&mut candidate);
    std::borrow::Cow::Owned(candidate)
}

#[cfg(test)]
#[allow(dead_code)]
fn row_summary(
    home: &Path,
    scope: &str,
    read: Option<&MatterRead<'_>>,
    doc: &Value,
) -> Result<Value> {
    row_summary_with_batch(home, scope, read, doc, None)
}

fn row_summary_with_batch(
    home: &Path,
    scope: &str,
    read: Option<&MatterRead<'_>>,
    doc: &Value,
    batch: Option<&peer_store::matter::MatterListBatchEntry>,
) -> Result<Value> {
    let id = doc["matterId"].as_str().unwrap_or("");
    let (run_count, mut latest_host_status) = match batch {
        Some(entry) => (entry.run_count, entry.latest_host_status.clone()),
        None => match read {
            Some(read) if !id.is_empty() => read.run_summary_signal(id)?,
            _ => (0, None),
        },
    };
    let mut lifecycle_run = None;
    let mut projected_doc = None;
    let mut candidate_review = Value::Null;
    let mut finalization = None;
    let latest_run_opt = if let Some(entry) = batch {
        if matches!(
            latest_host_status.as_deref(),
            Some(
                "verification_failed"
                    | "result_ready"
                    | "accepted"
                    | "verifying"
                    | "blocked"
                    | "cancelled"
            )
        ) || (run_count > 0 && latest_host_status.is_none())
            || worker_wait_run(doc).is_some()
            || doc["status"] == "delivered"
        {
            entry.latest_run.clone()
        } else {
            None
        }
    } else if let Some(read) = read
        && (matches!(
            latest_host_status.as_deref(),
            Some(
                "verification_failed"
                    | "result_ready"
                    | "accepted"
                    | "verifying"
                    | "blocked"
                    | "cancelled"
            )
        ) || (run_count > 0 && latest_host_status.is_none())
            || worker_wait_run(doc).is_some()
            || doc["status"] == "delivered")
    {
        read.runs(id, 0, 1, false)?.into_iter().next()
    } else {
        None
    };
    if let Some(read) = read
        && let Some(mut latest_run) = latest_run_opt
    {
        if latest_host_status.as_deref() == Some("result_ready")
            || latest_run["state"] == "blocked"
            || latest_run["hostStatus"] == "blocked"
        {
            project_run_host_status(read, scope, &mut latest_run);
            if let Some(status) = latest_run["hostStatus"].as_str() {
                latest_host_status = Some(status.to_owned());
            }
        }
        candidate_review = super::candidate_review::project_review(
            home,
            read,
            &candidate_document(doc),
            &latest_run,
            false,
        )?;
        finalization = super::finalization::projection(read, doc, &latest_run, home, None, false)?;
        if let Some(wake) = &finalization {
            let phase = match wake["kind"].as_str() {
                Some("running") => "reviewing",
                Some("queued") => "awaiting_review",
                _ => "review_failed",
            };
            if candidate_review.is_null() || candidate_review["phase"] == "review_failed" {
                candidate_review = json!({"phase":phase,"candidate":{"runId":wake["sessionId"],"followUpEpoch":wake["followUpEpoch"],"resultRevision":wake["resultRevision"],"briefRevision":doc["briefRevision"]}});
            }
        }
        if doc["status"] == "delivered" && doc["candidateReview"]["candidate"].is_object() {
            candidate_review["candidate"] = doc["candidateReview"]["candidate"].clone();
        }
        if superseded_worker_wait(doc, Some(&latest_run)) {
            let projected = projected_doc.insert(doc.clone());
            set_state(projected, Status::InProgress, None)?;
        }
        lifecycle_run = Some(latest_run);
    }
    let doc = projected_doc.as_ref().unwrap_or(doc);
    let events = match batch {
        Some(entry) => entry.open_collaboration_events.clone(),
        None => read
            .filter(|_| !id.is_empty())
            .map(|read| read.open_collaboration_events(id))
            .transpose()?
            .unwrap_or_default(),
    };
    let runs = lifecycle_run
        .or_else(|| {
            latest_host_status
                .as_ref()
                .map(|status| json!({"hostStatus": status}))
        })
        .into_iter()
        .collect::<Vec<_>>();
    let (lifecycle, waiting_on) =
        peer_protocol::project_matter::derive_matter_lifecycle(doc, &runs, &events);
    let mut summary = json!({
        "matterId": doc["matterId"], "number":doc["number"], "title":doc["title"],
        "revision":doc["revision"], "briefRevision":doc["briefRevision"],
        "status":doc["status"], "needsYou":doc["needsYou"],
        "waitReason":doc["waiting"]["reason"], "cancelReason":doc["cancelReason"],
        "cancelSettling":doc["cancelSettling"], "lastEffectiveChangeAt":doc["lastEffectiveChangeAt"],
        "updatedAt":doc["updatedAt"], "activeRunId":doc["activeRunId"],
        "deliveredAt":doc["delivery"]["deliveredAt"],
        "pendingDecision": unresolved_decision(doc),
        "runCount": run_count,
        "latestRunHostStatus": latest_host_status,
        "lifecycleState": lifecycle,
    });
    if let Some(active) = doc["activeRunId"].as_str()
        && (matches!(doc["status"].as_str(), Some("cancelled" | "delivered"))
            || runs
                .iter()
                .any(|r| (r["runId"] == active || r["sessionId"] == active) && !matter_run_live(r)))
    {
        summary["activeRunId"] = Value::Null;
    }
    if let Some(waiting) = waiting_on {
        summary["waitingOn"] = json!(waiting);
    }
    if unresolved_decision(doc) {
        summary["decisionQuestion"] = doc["needsYouDecision"]["question"].clone();
    }
    if let Some(wake) = finalization {
        summary["finalizationState"] =
            json!({"kind":wake["kind"],"canRetry":wake["canRetry"]==true});
    }
    if candidate_review.is_object() {
        summary["candidateReview"] = candidate_review;
    }
    if let Some(entry) = batch {
        attach_collaboration_from_batch(entry, doc, &mut summary);
        if let Some(gate) = &entry.open_gate {
            summary["openGate"] = gate.clone();
            summary["needsYou"] = true.into();
        }
    } else {
        attach_collaboration(read, id, doc, &mut summary)?;
        if let Some(read) = read {
            decision_gate::project(read, id, &mut summary, false)?;
        }
    }
    let awaiting_approval = runs
        .first()
        .is_some_and(|r| r["hostStatus"] == "awaiting_approval");
    let failure_code = runs.first().and_then(|r| {
        r["failureCode"]
            .as_str()
            .or_else(|| r["blockReason"].as_str())
    });
    attach_presentation_with_records(
        home,
        match batch.and_then(|entry| entry.presentation_records.as_ref()) {
            Some(records) => PresentationSource::Preloaded(records),
            None => PresentationSource::Read(read),
        },
        id,
        doc,
        &mut summary,
        awaiting_approval,
        failure_code,
    );
    Ok(summary)
}

enum PresentationSource<'a> {
    Read(Option<&'a MatterRead<'a>>),
    Preloaded(&'a peer_store::matter::v10::MatterPresentationRecords),
}

fn attach_presentation(
    home: &Path,
    read: Option<&MatterRead<'_>>,
    id: &str,
    doc: &Value,
    target: &mut Value,
    awaiting_approval: bool,
    failure_code: Option<&str>,
) {
    attach_presentation_with_records(
        home,
        PresentationSource::Read(read),
        id,
        doc,
        target,
        awaiting_approval,
        failure_code,
    );
}

fn attach_presentation_with_records(
    home: &Path,
    source: PresentationSource<'_>,
    id: &str,
    doc: &Value,
    target: &mut Value,
    awaiting_approval: bool,
    failure_code: Option<&str>,
) {
    match source {
        PresentationSource::Preloaded(records) => {
            if let Ok(bundle) =
                crate::vnext::projection::build_matter_presentation_from_records_with_home(
                    records,
                    Some(home),
                    awaiting_approval,
                    failure_code,
                )
            {
                apply_presentation_bundle(target, bundle);
                return;
            }
        }
        PresentationSource::Read(read) => {
            if let Some(read) = read.filter(|_| !id.is_empty())
                && let Ok(Some(records)) = read.presentation_records(id)
                && let Ok(bundle) =
                    crate::vnext::projection::build_matter_presentation_from_records_with_home(
                        &records,
                        Some(home),
                        awaiting_approval,
                        failure_code,
                    )
            {
                apply_presentation_bundle(target, bundle);
                return;
            }
        }
    }
    // Fallback for pre-v10 read paths / fixtures: still go through the single builder.
    let presentation = crate::vnext::projection::build_matter_presentation(
        &crate::vnext::projection::MatterPresentationInput {
            matter_id: id.to_owned(),
            number: doc["number"].as_u64().unwrap_or_default(),
            matter_status: doc["status"].as_str().unwrap_or("in_progress").to_owned(),
            has_open_gate: doc["needsYou"] == true || unresolved_decision(doc),
            awaiting_approval,
            failure_code: failure_code.map(str::to_owned),
            ..Default::default()
        },
    );
    target["presentation"] = json!(presentation);
}

fn apply_presentation_bundle(
    target: &mut Value,
    bundle: crate::vnext::projection::MatterPresentationBundle,
) {
    target["presentation"] = json!(bundle.presentation);
    target["workspaceBinding"] = json!(if bundle.is_git_worktree {
        "git_worktree"
    } else {
        "in_place"
    });
    target["legacyCompat"] = json!(bundle.legacy_compat);
    if let Some(ev) = bundle.evidence_facts {
        target["evidenceFacts"] = json!(ev);
    }
    if let Some(wf) = bundle.worktree_facts {
        target["worktreeFacts"] = json!(wf);
    }
    target["attentionFlags"] = json!(bundle.presentation.attention_flags);
}

fn attach_collaboration_from_batch(
    entry: &peer_store::matter::MatterListBatchEntry,
    doc: &Value,
    target: &mut Value,
) {
    if let Some(summary) = doc.get("diffSummary") {
        target["diffSummary"] = summary.clone();
    }
    if entry.latest_event_seq > 0 {
        target["latestSeq"] = json!(entry.latest_event_seq);
    } else if let Some(seq) = doc.get("latestSeq") {
        target["latestSeq"] = seq.clone();
    }
    let pointer = |kind: &str| {
        entry
            .latest_artifacts
            .iter()
            .filter(|row| row.kind == kind)
            .max_by_key(|row| (row.version, row.created_at.clone()))
            .map(|row| {
                json!({
                    "kind": row.kind,
                    "runId": row.run_id,
                    "relativePath": row.relative_path,
                    "sha256": row.sha256,
                    "bytes": row.bytes,
                })
            })
    };
    if let Some(spec) = pointer("spec") {
        target["specArtifact"] = spec;
    }
    if let Some(report) = pointer("report") {
        target["latestReportArtifact"] = report;
    }
    if let Some(diff) = pointer("diff") {
        target["latestDiffArtifact"] = diff;
    }
}

fn attach_collaboration(
    read: Option<&MatterRead<'_>>,
    id: &str,
    doc: &Value,
    target: &mut Value,
) -> Result<()> {
    if let Some(summary) = doc.get("diffSummary") {
        target["diffSummary"] = summary.clone();
    }
    let Some(read) = read.filter(|_| !id.is_empty()) else {
        if let Some(seq) = doc.get("latestSeq") {
            target["latestSeq"] = seq.clone();
        }
        return Ok(());
    };
    match read.latest_matter_event_seq(id) {
        Ok(seq) if seq > 0 => target["latestSeq"] = json!(seq),
        _ => {
            if let Some(seq) = doc.get("latestSeq") {
                target["latestSeq"] = seq.clone();
            }
        }
    }
    let artifacts = read.latest_matter_artifacts(id)?;
    let pointer = |kind: &str| {
        artifacts
            .iter()
            .filter(|row| row.kind == kind)
            .max_by_key(|row| (row.version, row.created_at.clone()))
            .map(|row| {
                json!({
                    "kind": row.kind,
                    "runId": row.run_id,
                    "relativePath": row.relative_path,
                    "sha256": row.sha256,
                    "bytes": row.bytes,
                })
            })
    };
    if let Some(spec) = pointer("spec") {
        target["specArtifact"] = spec;
    }
    if let Some(report) = pointer("report") {
        target["latestReportArtifact"] = report;
    }
    if let Some(diff) = pointer("diff") {
        target["latestDiffArtifact"] = diff;
    }
    Ok(())
}

fn superseded_worker_wait(doc: &Value, latest: Option<&Value>) -> bool {
    worker_wait_run(doc)
        .zip(latest.and_then(|run| run["sessionId"].as_str()))
        .is_some_and(|(waiting, latest)| waiting != latest)
}

impl MatterService {
    pub fn list(&self, scope: &str, page: &ListPage) -> Result<Value> {
        if !is_valid_workspace_id(scope) {
            return Err(invalid());
        }
        let limit = page.limit.unwrap_or(25).clamp(1, 100);
        let delivered_limit = page.delivered_limit.unwrap_or(5).clamp(1, 100);
        self.read(scope, |read| {
            let groups = [
                (
                    NeedsYou,
                    "needsYou",
                    "needsYouCursor",
                    &page.needs_you_cursor,
                    limit,
                ),
                (Active, "active", "activeCursor", &page.active_cursor, limit),
                (
                    Delivered,
                    "delivered",
                    "deliveredCursor",
                    &page.delivered_cursor,
                    delivered_limit,
                ),
                (
                    Cancelled,
                    "cancelled",
                    "cancelledCursor",
                    &page.cancelled_cursor,
                    limit,
                ),
            ];
            let (active, cancelled) = read
                .map(MatterRead::counts)
                .transpose()?
                .unwrap_or_default();
            let mut result = json!({
                "ok":true, "version": VERSION, "workspaceId":scope, "activeCount":active,
                "cancelledCount":cancelled,
            });
            for (group, key, cursor_key, cursor, limit) in groups {
                let (items, next) = slice(
                    &self.home,
                    read,
                    scope,
                    group,
                    key,
                    cursor.as_deref(),
                    limit,
                )?;
                result[key] = json!(items);
                result[cursor_key] = json!(next);
            }
            Ok(result)
        })
    }

    pub fn get(&self, scope: &str, id: &str, page: &DetailPage) -> Result<Value> {
        self.get_detail(scope, id, page, false)
    }

    pub(super) fn get_detail(
        &self,
        scope: &str,
        id: &str,
        page: &DetailPage,
        include_active_run: bool,
    ) -> Result<Value> {
        if !is_valid_workspace_id(scope) {
            return Err(invalid());
        }
        let number = if let Some(raw_num) = id.strip_prefix('#').or_else(|| {
            (!id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())).then_some(id)
        }) {
            Some(
                raw_num
                    .parse::<u64>()
                    .ok()
                    .filter(|value| {
                        raw_num.bytes().all(|byte| byte.is_ascii_digit())
                            && (1..=i64::MAX as u64).contains(value)
                    })
                    .ok_or_else(invalid)?,
            )
        } else {
            validate_key(id)?;
            None
        };
        let activity_limit = page.activity_limit.unwrap_or(30).clamp(1, 100);
        let run_limit = page.run_limit.unwrap_or(20).clamp(1, 100);
        let offset = page.run_offset.unwrap_or(0);
        let mut detail=self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            let mut doc = match number {
                Some(number) => read.get_by_number(number)?,
                None => read.get(id)?,
            };
            let id = doc["matterId"].as_str().ok_or_else(invalid)?.to_owned();
            doc.as_object_mut()
                .ok_or_else(invalid)?
                .remove("lastDecisionReceipt");
            if !unresolved_decision(&doc) {
                doc["needsYouDecision"] = Value::Null;
            }
            let mut activities =
                read.activities(&id, page.after_seq.unwrap_or(0), activity_limit + 1)?;
            let next_activity = if activities.len() > activity_limit as usize {
                activities.pop();
                activities.last().map(|activity| activity.seq)
            } else {
                None
            };
            let mut runs = read.runs(&id, offset, run_limit + 1, false)?;
            let mut next_run = if runs.len() > run_limit as usize {
                runs.pop();
                Some(offset.saturating_add(run_limit))
            } else {
                None
            };
            for run in &mut runs {
                execution::retain_human_timeline_evidence(run);
                project_run_host_status(read, scope, run);
                project_worker_approval(&self.home, scope, run);
            }
            if offset == 0
                && let Some(run) = runs.first_mut()
            {
                self.project_finalization(read, &doc, run)?;
            }
            if !activity::protected_history(&doc) {
                for item in &mut activities {
                    if matches!(
                        item.kind.as_str(),
                        "decision_asked"
                            | "decision_answered"
                            | "worker_coordination"
                            | "matter_thread_message"
                            | "matter_reviewed"
                    ) {
                        item.body.clear();
                        item.payload = json!({"sourceUnavailable":true});
                    }
                }
            }
            let last = read.last_activity_seq(&id)?;
            let activity_page = self.read_activity_page(read, &doc, page, activity_limit, last)?;
            self.project_effective_review(read, &mut doc);
            let open_events = read.open_collaboration_events(&id)?;
            if superseded_worker_wait(&doc, runs.first()) && offset == 0 {
                set_state(&mut doc, Status::InProgress, None)?;
            }
            let latest = if offset == 0 {
                runs.first().cloned()
            } else {
                read.runs(&id, 0, 1, false)?.into_iter().next()
            };
            doc["candidateReview"] = super::candidate_review::review_projection(
                &self.home,
                read,
                &candidate_document(&doc),
                latest.as_ref().unwrap_or(&Value::Null),
            )?;
            self.project_document(read, &mut doc, &runs, &open_events)?;
            attach_collaboration(Some(read), &id, &doc.clone(), &mut doc)?;
            let active_run = if let Some(active_id) = doc["activeRunId"].as_str() {
                let active = if matches!(doc["status"].as_str(), Some("cancelled" | "delivered")) {
                    None
                } else {
                    self.active_run_for_tool(read, scope, &id, active_id, &mut runs)?
                        .filter(matter_run_live)
                };
                if active.is_none() {
                    doc["activeRunId"] = Value::Null;
                }
                active
            } else {
                None
            };
            crate::orchestration::project_detail(read, &id, &mut doc)?;
            let awaiting_approval = latest
                .as_ref()
                .is_some_and(|r| r["hostStatus"] == "awaiting_approval");
            let failure = latest.as_ref().and_then(|run| current_failure(&doc, run));
            let failure_code = failure.as_ref().and_then(|f| f["code"].as_str());
            let doc_snapshot = doc.clone();
            attach_presentation(
                &self.home,
                Some(read),
                &id,
                &doc_snapshot,
                &mut doc,
                awaiting_approval,
                failure_code,
            );
            if next_run.is_none() {
                runs.extend(read.historical_session_page(
                    &id,
                    offset,
                    run_limit + 1 - runs.len() as u32,
                )?);
                if runs.len() > run_limit as usize {
                    runs.pop();
                    next_run = Some(offset.saturating_add(run_limit));
                }
            }
            let all_runs_for_summary = if offset == 0 && next_run.is_none() {
                runs.clone()
            } else {
                let mut fetched = read.runs(&id, 0, 100, false)?;
                for run in &mut fetched {
                    execution::retain_human_timeline_evidence(run);
                    project_run_host_status(read, scope, run);
                    project_worker_approval(&self.home, scope, run);
                }
                if fetched.len() < 100 {
                    fetched.extend(read.historical_session_page(
                        &id,
                        0,
                        100 - fetched.len() as u32,
                    )?);
                }
                fetched
            };
            let worker_runs = build_worker_thread_summaries(&doc, &all_runs_for_summary);
            doc["workerRuns"] = json!(worker_runs);
            let mut detail = json!({
                "ok":true, "version":VERSION, "matter":doc, "runs":runs, "workerRuns": worker_runs, "nextRunOffset":next_run,
                "activities":activities, "nextActivitySeq":next_activity,"lastActivitySeq":last,
                "activityPage":activity_page,
            });
            if offset == 0 {
                detail["currentFailure"] = json!(failure);
            }
            if include_active_run {
                detail["activeRun"] = json!(active_run);
            }
            Ok(detail)
        })?;
        // Run Git only on an open detail, outside the SQLite reader and
        // only after revalidating the registered checkout against this Bot.
        if detail["matter"]["presentation"]["phase"] == "effect_unknown"
            && let Some(binding) = detail["runs"][0].get("deliveryBinding")
            && binding["executionIsolation"] == "worktree"
            && let Ok(Some(entry)) = crate::ProjectRegistry::new(&self.home).get(scope)
            && crate::worktree::verify_target(
                &self.home,
                std::path::Path::new(&entry.path),
                binding,
            )
            && let Some(wf) = crate::worktree::collect_worktree_facts(binding)
        {
            detail["matter"]["worktreeFacts"] = json!({"aheadCommits":wf.ahead_commits,"dirtyCount":wf.dirty_count,"untrackedCount":wf.untracked_count});
        }
        Ok(detail)
    }

    fn active_run_for_tool(
        &self,
        read: &MatterRead<'_>,
        scope: &str,
        id: &str,
        active_id: &str,
        runs: &mut [Value],
    ) -> Result<Option<Value>> {
        if let Some(run) = runs.iter().find(|run| {
            run["sessionId"].as_str() == Some(active_id) || run["runId"].as_str() == Some(active_id)
        }) {
            return Ok(Some(summarize_run(run)));
        }
        // Legacy file-backed runs stored the session identity in SQLite and the
        // shared Run identity in the managed metadata.
        let meta = self.meta(id, active_id);
        let legacy_session = (meta["runId"].as_str() == Some(active_id))
            .then(|| meta["sessionId"].as_str())
            .flatten();
        let Some(mut run) = read.run_by_identity(id, active_id, legacy_session)? else {
            return Ok(None);
        };
        if run["runId"].is_null()
            && legacy_session.is_some_and(|session| run["sessionId"].as_str() == Some(session))
        {
            run["runId"] = json!(active_id);
            if let Some(latest) = runs
                .iter_mut()
                .find(|row| row["sessionId"] == run["sessionId"] && row["runId"].is_null())
            {
                latest["runId"] = json!(active_id);
            }
        }
        project_run_host_status(read, scope, &mut run);
        Ok(Some(summarize_run(&run)))
    }
}

/// Build the strongly typed, human-readable `workerRuns[]` summary array for a Matter
/// (Item #735). Sorted active-first, then newest `startedAt`, `followUpEpoch`, `runId`.
pub(super) fn build_worker_thread_summaries(doc: &Value, runs: &[Value]) -> Vec<Value> {
    let matter_title = doc["title"].as_str();
    let matter_terminal = matches!(doc["status"].as_str(), Some("delivered" | "cancelled"));
    let sibling_run_count = runs.len().max(1);
    let mut rows: Vec<(bool, i64, u64, String, Value)> = Vec::with_capacity(runs.len());
    for run in runs {
        let run_id = run["runId"]
            .as_str()
            .or_else(|| run["id"].as_str())
            .or_else(|| run["sessionId"].as_str())
            .unwrap_or("")
            .trim();
        if run_id.is_empty() {
            continue;
        }
        let session_id = run["sessionId"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(run_id);
        let follow_up_epoch = run["followUpEpoch"]
            .as_u64()
            .or_else(|| run["epoch"].as_u64())
            .unwrap_or(0);
        let worker_conversation_id = run["workerConversationId"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let runtime_id = run["runtimeIdentity"]["manifestId"]
            .as_str()
            .or_else(|| run["runtimeIdentity"]["runRuntimeKind"].as_str())
            .or_else(|| run["engine"].as_str())
            .or_else(|| run["executorKind"].as_str())
            .or_else(|| run["runtimeKind"].as_str())
            .or_else(|| run["runtime"]["kind"].as_str())
            .unwrap_or("peer")
            .trim()
            .to_owned();
        let model_id = run["runtimeIdentity"]["modelId"]
            .as_str()
            .or_else(|| run["model"].as_str())
            .or_else(|| run["runtime"]["model"].as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let reasoning_effort = run["reasoningEffort"]
            .as_str()
            .or_else(|| run["effort"].as_str())
            .or_else(|| run["runtime"]["effort"].as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let host_status = run["hostStatus"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let raw_state = run["state"].as_str().unwrap_or("").trim();
        let status = match host_status.as_deref() {
            Some(
                hs @ ("awaiting_approval"
                | "waiting_agent"
                | "verifying"
                | "result_ready"
                | "verification_failed"
                | "awaiting_outcome"
                | "stopping"),
            ) => hs.to_owned(),
            _ if !raw_state.is_empty() => raw_state.to_owned(),
            _ => host_status.clone().unwrap_or_else(|| "unknown".to_owned()),
        };
        let is_active = !matter_terminal && matter_run_live(run);
        let is_read_only = run["readOnly"] == true
            || run["isReadOnly"] == true
            || matches!(
                run["executionMode"].as_str(),
                Some("read_only" | "read_only_review" | "read_only_research")
            );
        let started_at = run["startedAt"]
            .as_str()
            .or_else(|| run["createdAt"].as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let ended_at = run["endedAt"]
            .as_str()
            .or_else(|| run["settledAt"].as_str())
            .or_else(|| run["completedAt"].as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        let started_ms = started_at.as_deref().and_then(crate::parse_iso_ms);
        let ended_ms = ended_at.as_deref().and_then(crate::parse_iso_ms);
        let duration_ms = started_ms
            .zip(ended_ms)
            .map(|(s, e)| e.saturating_sub(s).max(0) as u64);
        let title = peer_state_kernel::derive_worker_title(&peer_state_kernel::WorkerTitleInput {
            explicit_worker_title: run["workerTitle"].as_str(),
            plan_title: run["title"].as_str().or_else(|| run["roleLabel"].as_str()),
            matter_title,
            brief: run["brief"].as_str(),
            instruction: run["rawInstruction"]
                .as_str()
                .or_else(|| run["instruction"].as_str()),
            finalization_summary: run["finalizationSummary"].as_str(),
            summary: run["summary"].as_str(),
            attempt_no: run["attemptNo"].as_u64(),
            sibling_run_count,
            engine_label: Some(&runtime_id),
        });
        let value = json!({
            "runId": run_id,
            "sessionId": session_id,
            "followUpEpoch": follow_up_epoch,
            "workerConversationId": worker_conversation_id,
            "title": title,
            "status": status,
            "hostStatus": host_status,
            "runtimeId": runtime_id,
            "modelId": model_id,
            "reasoningEffort": reasoning_effort,
            "startedAt": started_at,
            "endedAt": ended_at,
            "durationMs": duration_ms,
            "isActive": is_active,
            "isReadOnly": is_read_only,
        });
        rows.push((
            is_active,
            started_ms.unwrap_or(0),
            follow_up_epoch,
            run_id.to_owned(),
            value,
        ));
    }
    rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| b.3.cmp(&a.3))
    });
    rows.truncate(100);
    rows.into_iter().map(|(_, _, _, _, v)| v).collect()
}

impl MatterService {
    fn read_activity_page(
        &self,
        read: &MatterRead<'_>,
        doc: &Value,
        args: &DetailPage,
        limit: u32,
        last: u64,
    ) -> Result<Value> {
        let id = matter_id(doc)?;
        let scope = doc["workspaceId"].as_str().ok_or_else(invalid)?;
        let generation = || {
            let policy = peer_store::PolicyStore::new(&self.home)
                .read_existing(scope)
                .ok();
            let memory = crate::bot_memory_scope(&self.home, scope)
                .ok()
                .and_then(|scope| {
                    peer_store::memory_governance::MemoryGovernance::existing_revocation_epoch(
                        &self.home, &scope,
                    )
                    .ok()
                });
            crate::sha256_hex(
                json!([
                    activity::protected_history(doc),
                    policy.map(|p| p.revision),
                    memory.flatten().unwrap_or_default(),
                ])
                .to_string()
                .as_bytes(),
            )
        };
        let read_generation = generation();
        let invalid_cursor = || MatterError::Rejected("INVALID_CURSOR");
        let cursor: Option<ActivityCursor> = args
            .activity_cursor
            .as_deref()
            .map(|raw| {
                if raw.len() > 768 || args.after_seq.is_some() {
                    return Err(invalid_cursor());
                }
                let cursor: ActivityCursor =
                    serde_json::from_str(raw).map_err(|_| invalid_cursor())?;
                if cursor.scope != scope
                    || cursor.matter_id != id
                    || cursor.snapshot_seq > last
                    || cursor.before_seq == 0
                    || cursor.before_seq > cursor.snapshot_seq
                    || cursor.read_generation != read_generation
                {
                    return Err(invalid_cursor());
                }
                Ok(cursor)
            })
            .transpose()?;
        let snapshot_seq = cursor.as_ref().map_or(last, |cursor| cursor.snapshot_seq);
        let mut rows = if let Some(after) = args.after_seq {
            if after > last {
                return Err(invalid_cursor());
            }
            read.activities(id, after, limit + 1)?
        } else {
            read.activities_before(
                id,
                cursor.map_or(last, |cursor| cursor.before_seq - 1),
                limit + 1,
            )?
        };
        let more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        let mut next_cursor = None;
        if args.after_seq.is_none() {
            rows.reverse();
            if more && let Some(first) = rows.first() {
                next_cursor = Some(
                    serde_json::to_string(&ActivityCursor {
                        scope: scope.to_owned(),
                        matter_id: id.to_owned(),
                        snapshot_seq,
                        before_seq: first.seq,
                        read_generation: read_generation.clone(),
                    })
                    .map_err(|_| invalid())?,
                );
            }
        }
        let through = rows
            .last()
            .map_or(args.after_seq.unwrap_or(0), |row| row.seq);
        let rows = self.project_activity(doc, rows, read)?;
        if generation() != read_generation {
            return Err(MatterError::Rejected("MATTER_READ_REVOKED"));
        }
        Ok(json!({
            "snapshotSeq":snapshot_seq,"throughSeq":through,"nextCursor":next_cursor,"hasMore":more,
            "items":rows,"watermarks":{
                "thread":read.activity_watermark_at(id, "thread", snapshot_seq)?,
                "coordination":read.activity_watermark_at(id, "coordination", snapshot_seq)?,
            },
        }))
    }

    fn project_document(
        &self,
        read: &MatterRead<'_>,
        doc: &mut Value,
        runs: &[Value],
        open_events: &[Value],
    ) -> Result<()> {
        let scope = doc["workspaceId"].as_str().ok_or_else(invalid)?;
        let id = matter_id(doc)?;
        let source = doc["originMessageId"].as_str().or_else(|| {
            (doc["origin"]["kind"] == "message")
                .then(|| doc["origin"]["ref"].as_str())
                .flatten()
        });
        let parent = source
            .map(|id| read.logical_input_origin(id))
            .transpose()?
            .flatten();
        let chat = doc["originChatId"].as_str().or(parent.as_deref());
        let origin = chat
            .zip(source)
            .filter(|(chat, _)| parent.as_deref() == Some(*chat));
        let origin_projection = if doc["originKind"] == "group_chat" {
            match doc["originGroupChatId"].as_str().zip(source) {
                Some((group, message))
                    if crate::group_chat::GroupChatOrchestrator::new(&self.home)
                        .admits_matter_source(group, message, scope) =>
                {
                    json!({
                        "originKind":"group_chat","originGroupChatId":group,"originMessageId":message,
                        "workspaceId":scope,"validity":"available",
                    })
                }
                _ => {
                    json!({"originKind":"group_chat","validity":"unavailable","reasonCode":"ORIGIN_MESSAGE_UNAVAILABLE"})
                }
            }
        } else {
            match origin {
                Some((chat, source)) => {
                    json!({"chatId":chat,"messageId":source,"validity":"available"})
                }
                None if source.is_some() => {
                    json!({"validity":"unavailable","reasonCode":"ORIGIN_MESSAGE_UNAVAILABLE"})
                }
                None => Value::Null,
            }
        };
        let active = require_active(doc).is_ok();
        let last = &doc["delivery"];
        let actions = json!({
            "send":activity::protected_history(doc), "comment":activity::protected_history(doc),
            "answer":active && unresolved_decision(doc), "export":true,
            "cancel":active,"reopen":doc["status"] == "delivered",
        });
        let catalog = if activity::protected_history(doc) {
            let mut resources = self.project_deliverables(read, scope, id, last, runs);
            resources.extend(self.pull_request_deliverables(read, doc, runs));
            resources
        } else {
            Vec::new()
        };
        if doc["originKind"] != "group_chat" && origin.is_some() {
            doc["originChatId"] = origin_projection["chatId"].clone();
            doc["originMessageId"] = origin_projection["messageId"].clone();
        }
        doc["source"] = origin_projection;
        doc["actions"] = actions;
        doc["deliverables"] = json!(catalog);
        if !activity::protected_history(doc) {
            doc["needsYouDecision"] = Value::Null;
            if let Some(fields) = doc.as_object_mut() {
                fields.remove("externalLinks");
                fields.remove("waitingOn");
            }
        }
        let (lifecycle, waiting_on) =
            peer_protocol::project_matter::derive_matter_lifecycle(doc, runs, open_events);
        doc["lifecycleState"] = json!(lifecycle);
        if !doc["waitingOn"].is_object() {
            match waiting_on {
                Some(waiting) => doc["waitingOn"] = json!(waiting),
                None => {
                    doc.as_object_mut().map(|fields| fields.remove("waitingOn"));
                }
            }
        }
        Ok(())
    }

    pub fn accepts_thread_input(&self, scope: &str, id: &str) -> Result<()> {
        self.read(scope, |read| {
            let doc = read.ok_or(MatterStoreError::NotFound)?.get(id)?;
            if !activity::protected_history(&doc) {
                return Err(MatterError::Rejected("MATTER_HISTORY_WITHHELD"));
            }
            Ok(())
        })
    }

    pub fn admits_run_context(
        &self,
        scope: &str,
        id: &str,
        session: &str,
        epoch: u64,
    ) -> Result<()> {
        self.accepts_thread_input(scope, id)?;
        self.read(scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?
                .run(id, session, epoch)?;
            Ok(())
        })
    }

    pub(crate) fn presentation_bundle(
        &self,
        scope: &str,
        id: &str,
    ) -> Result<Option<crate::vnext::projection::MatterPresentationBundle>> {
        self.read(scope, |read| {
            let Some(read) = read else { return Ok(None) };
            let Some(records) = read.presentation_records(id)? else {
                return Ok(None);
            };
            Ok(
                crate::vnext::projection::build_matter_presentation_from_records_with_home(
                    &records,
                    Some(&self.home),
                    false,
                    None,
                )
                .ok(),
            )
        })
    }

    pub(crate) fn session_owner(
        &self,
        scope: &str,
        session: &str,
        epoch: u64,
    ) -> Result<Option<peer_protocol::project_matter::MatterOwner>> {
        self.read(scope, |read| {
            let Some(read) = read else { return Ok(None) };
            let Some(id) = read.session_owner(session)? else {
                return Ok(None);
            };
            let doc = read.get(&id)?;
            Ok(Some(peer_protocol::project_matter::MatterOwner {
                matter_id: id.clone(),
                matter_number: Some(doc["number"].as_u64().ok_or_else(invalid)?),
                follow_up_epoch: epoch,
                run_available: read.run(&id, session, epoch).is_ok()
                    && activity::protected_history(&doc),
            }))
        })
    }

    pub fn session_owners(
        &self,
        scope: &str,
        session_ids: &[Value],
    ) -> Result<Vec<Option<String>>> {
        self.read(scope, |read| {
            session_ids
                .iter()
                .map(|session| match (read, session["sessionId"].as_str()) {
                    (Some(read), Some(id)) => Ok(read.session_owner(id)?),
                    _ => Ok(None),
                })
                .collect()
        })
    }

    pub(crate) fn safe_catalog(&self, scope: &str) -> Result<Value> {
        let data = self.list(
            scope,
            &ListPage {
                limit: Some(8),
                ..Default::default()
            },
        )?;
        let items: Vec<_> = ["needsYou", "active"]
            .into_iter()
            .flat_map(|group| data[group].as_array().into_iter().flatten())
            .take(8)
            .map(safe_row)
            .collect();
        Ok(json!(items))
    }

    pub(crate) fn safe_item(&self, scope: &str, id: &str) -> Result<Value> {
        self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            Ok(safe_row(&read.get(id)?))
        })
    }

    pub(crate) fn turn_context(&self, scope: &str, id: &str) -> Result<Value> {
        self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            let doc = read.get(id)?;
            let last_seq = read
                .activities(id, 0, 1)?
                .first()
                .map(|a| a.seq)
                .unwrap_or(0);
            let mut runs = read.runs(id, 0, 8, false)?;
            let provenance = peer_store::ToolProvenance::new(&self.home);
            for run in &mut runs {
                execution::retain_human_timeline_evidence(run);
                project_run_host_status(read, scope, run);
                project_worker_approval(&self.home,scope,run);
                let checkpoint=run_plan_snapshot(read,scope,run);
                let worker=checkpoint.as_ref().and_then(|p|p["delegationOrigin"]["workerConversationId"].as_str());
                let verifier=checkpoint.as_ref().filter(|p|p["verificationReport"]["passed"]==true && p["delegationOrigin"]["independentVerifier"]=="passed").and_then(|p|p["delegationOrigin"]["verifierConversationId"].as_str());
                let indexed=checkpoint.as_ref().and_then(|p|provenance.list_for_plan_record(p,None).ok()).unwrap_or_default();
                let accepted=checkpoint.as_ref().map(review::result_evidence).unwrap_or_default();
                run["evidenceCatalog"] = json!(indexed.iter()
                    .filter(|row| (row["planId"].is_string() && row["planId"] == run["planId"]
                            || row["planId"].is_null() && row["conversationId"].as_str().is_some_and(|c| Some(c)==worker || Some(c)==verifier))
                        && row["evidenceRef"].as_str().is_some_and(|reference| accepted.iter().any(|kept| kept == reference)))
                    .map(|row| json!({"evidenceRef":row["evidenceRef"],"toolName":row["toolName"]}))
                    .collect::<Vec<_>>());
            }
            let mut activities = read.recent_activities(id, 6)?;
            activities.reverse();
            Ok(json!({
                "target":safe_row(&doc), "goal":doc["goal"], "constraints":doc["constraints"],
                "doneMeans":doc["doneMeans"], "revision":doc["revision"],
                "briefRevision":doc["briefRevision"], "waiting":doc["waiting"],
                "waitingOn":doc["waitingOn"],
                "externalLinks":if activity::protected_history(&doc) {
                    doc["externalLinks"].as_array().map(|links| links.iter().take(10).cloned().collect::<Vec<_>>()).unwrap_or_default()
                } else { Vec::new() },
                "activityStartSeq":last_seq, "historyWithheld":doc["historyWithheld"],
                "reopenedAt":doc["reopenedAt"],"review":doc["review"],
                "runs":runs,
                "activities": activities.iter().map(|a| json!({
                    "seq":a.seq,"kind":a.kind,"body":a.body.chars().take(500).collect::<String>(),
                })).collect::<Vec<_>>(),
            }))
        })
    }

    pub fn export_matter_markdown(&self, scope: &str, id: &str) -> Result<String> {
        let result = self.get(
            scope,
            id,
            &DetailPage {
                activity_limit: Some(100),
                ..Default::default()
            },
        )?;
        let doc = &result["matter"];
        use std::fmt::Write as _;
        let mut output = String::new();
        let _ = writeln!(
            output,
            "# #{} {}\n",
            doc["number"],
            markdown_text(&doc["title"])
        );
        let _ = writeln!(
            output,
            "- Status: {}\n- Brief revision: {}\n",
            markdown_text(&doc["status"]),
            doc["briefRevision"]
        );
        let _ = writeln!(output, "## Goal\n\n{}\n", markdown_text(&doc["goal"]));
        if let Some(constraints) = doc["constraints"]
            .as_array()
            .filter(|items| !items.is_empty())
        {
            output.push_str("## Constraints\n\n");
            for item in constraints {
                let _ = writeln!(output, "- {}", markdown_text(item));
            }
            output.push('\n');
        }
        output.push_str("## Done means\n\n");
        if let Some(items) = doc["doneMeans"].as_array() {
            for item in items {
                let _ = writeln!(
                    output,
                    "- {} ({})",
                    markdown_text(&item["text"]),
                    markdown_text(&item["status"])
                );
            }
        } else {
            let _ = writeln!(output, "{}", markdown_text(&doc["doneMeans"]));
        }
        for (key, label) in [("waiting", "Waiting"), ("delivery", "Delivery")] {
            let value = if key == "waiting" {
                &doc[key]["reason"]
            } else {
                &doc[key]["summary"]
            };
            if value.is_string() {
                let _ = writeln!(output, "\n## {label}\n\n{}", markdown_text(value));
            }
        }
        if doc["cancelReason"].is_string() {
            let _ = writeln!(
                output,
                "\n## Cancellation\n\n{}",
                markdown_text(&doc["cancelReason"])
            );
        }
        output.push_str("\n## Activity\n\n");
        for activity in result["activities"].as_array().into_iter().flatten() {
            let _ = writeln!(
                output,
                "- {} {} {}",
                activity["seq"],
                markdown_text(&activity["kind"]),
                markdown_text(&activity["body"])
            );
        }
        if result["nextActivitySeq"].is_number() {
            output.push_str("\n*Activity export limited to the first 100 entries.*\n");
        }
        Ok(output)
    }
}

fn safe_row(doc: &Value) -> Value {
    json!({
        "matterId":doc["matterId"], "number":doc["number"], "status":doc["status"],
        "title":doc["title"], "updatedAt":doc["updatedAt"],
    })
}

fn markdown_text(value: &Value) -> String {
    let redacted = crate::redact_shell_output(value.as_str().unwrap_or_default());
    if crate::memory::memory_secret_reason(&redacted).is_some() {
        return "[redacted]".to_owned();
    }
    let mut escaped = String::new();
    for c in redacted.chars() {
        match c {
            '\n' | '\r' | '\t' => escaped.push(' '),
            '\\' | '*' | '_' | '[' | ']' | '<' | '>' | '`' | '&' | '|' | '#' => {
                escaped.push('\\');
                escaped.push(c);
            }
            _ => escaped.push(c),
        }
    }
    escaped
}

impl MatterService {
    /// Project only dossier metadata, using the same scope and memory admission
    /// as the original Matter reader. No Page store owns Matter content.
    pub(crate) fn page_dossiers(
        &self,
        scope: &str,
        target: Option<&str>,
    ) -> Result<Vec<peer_protocol::pages::PageRecord>> {
        self.read(scope, |read| {
            let Some(read) = read else {
                return Ok(Vec::new());
            };
            if let Some(id) = target {
                validate_key(id)?;
                return Ok(vec![self.page_dossier(read, scope, read.get(id)?)?]);
            }
            let mut records = Vec::new();
            for group in [NeedsYou, Active, Delivered, Cancelled] {
                let mut before: Option<Cursor> = None;
                loop {
                    let rows = read.list(
                        group,
                        before
                            .as_ref()
                            .map(|cursor| (cursor.at.as_str(), cursor.number)),
                        100,
                    )?;
                    let group_name = if group == Delivered {
                        "delivered"
                    } else {
                        "active"
                    };
                    before = rows
                        .last()
                        .and_then(|last| Cursor::from_row(scope, group_name, last))
                        .and_then(|raw| serde_json::from_str(&raw).ok());
                    let more = rows.len() == 100 && before.is_some();
                    for doc in rows {
                        records.push(self.page_dossier(read, scope, doc)?);
                    }
                    if !more {
                        break;
                    }
                }
            }
            Ok(records)
        })
    }

    fn page_dossier(
        &self,
        read: &MatterRead<'_>,
        scope: &str,
        mut doc: Value,
    ) -> Result<peer_protocol::pages::PageRecord> {
        use peer_protocol::pages::{PageKind, PageOrigin, PageRecord};
        self.project_effective_review(read, &mut doc);
        let id = matter_id(&doc)?;
        let criteria = doc["doneMeans"].as_array();
        let checks = doc["review"]["criteria"]
            .as_array()
            .or_else(|| doc["delivery"]["review"]["criteria"].as_array());
        let checked = |item: &Value| {
            item["status"] == "met"
                && checks.is_some_and(|checks| {
                    checks.iter().any(|check| {
                        check["criterionId"] == item["id"]
                            && check["status"] == "met"
                            && check["evidenceRefs"]
                                .as_array()
                                .is_some_and(|refs| !refs.is_empty())
                    })
                })
        };
        let count = |items: &Value| items.as_array().map_or(0, |items| items.len() as u64);
        let delivered = &doc["delivery"];
        Ok(PageRecord {
            id: format!("matter:{scope}:{id}"),
            kind: PageKind::MatterDossier,
            title: doc["title"].as_str().unwrap_or_default().to_owned(),
            format: None,
            owner_bot_id: scope.to_owned(),
            group_chat_id: None,
            origin_ref: Some(PageOrigin::Matter {
                workspace_id: scope.to_owned(),
                matter_id: id.to_owned(),
            }),
            revision: doc["revision"].as_u64().ok_or_else(invalid)?,
            updated_at: doc["lastEffectiveChangeAt"]
                .as_str()
                .ok_or_else(invalid)?
                .to_owned(),
            pinned: false,
            pin_revision: 0,
            archived: false,
            status: doc["status"].as_str().map(str::to_owned),
            verified_count: Some(
                criteria
                    .into_iter()
                    .flatten()
                    .filter(|item| checked(item))
                    .count() as u64,
            ),
            check_count: Some(count(&doc["doneMeans"])),
            waived_count: Some(
                criteria
                    .into_iter()
                    .flatten()
                    .filter(|item| item["status"] == "waived")
                    .count() as u64,
            ),
            deliverable_count: Some(if delivered["deliverables"].is_array() {
                count(&delivered["deliverables"])
            } else {
                count(&doc["pullRequestLinks"])
            }),
        })
    }
}

fn normalize_legacy_gate(run: &mut Value, plan: &Value) {
    let git = &plan["matterResultGit"];
    let base = git
        .get("baseSha")
        .unwrap_or(&plan["deliveryBinding"]["baselineCommit"]);
    if git["clean"] == true
        && base.as_str().is_some_and(|s| !s.is_empty())
        && git["commit"] == *base
        && plan["delegationOrigin"]["diffSummary"]["filesChanged"] == 0
    {
        replace_legacy_code(run);
    }
}
fn replace_legacy_code(run: &mut Value) {
    if let Some(codes) = run
        .get_mut("verificationV2")
        .and_then(|v| v.pointer_mut("/deterministic_gate/codes"))
        .and_then(Value::as_array_mut)
    {
        for code in codes {
            if *code == "invalid_or_dirty_commit" {
                *code = json!("no_code_changes")
            }
        }
    }
}

#[test]
fn clean_legacy_gate_remains_blocked() {
    let mut run = json!({"verificationV2":{"deterministic_gate":{"state":"blocked","codes":["invalid_or_dirty_commit"]}}});
    let plan = json!({"matterResultGit":{"clean":true,"commit":"abc"},"deliveryBinding":{"baselineCommit":"abc"},"delegationOrigin":{"diffSummary":{"filesChanged":0}}});
    normalize_legacy_gate(&mut run, &plan);
    assert_eq!(
        run["verificationV2"]["deterministic_gate"],
        json!({"state":"blocked","codes":["no_code_changes"]})
    );
}

#[test]
fn current_failure_and_worker_identity_are_scoped() {
    let doc = json!({"activeRunId":"next"});
    let mut run = json!({"runId":"old","sessionId":"s","followUpEpoch":2,"hostStatus":"failed","model":"default","runtimeIdentity":{"effort":"high","model":"actual","manifestId":"peer"}});
    assert!(current_failure(&doc, &run).is_none());
    assert_eq!(summarize_run(&run)["model"], "actual");
    assert_eq!(summarize_run(&run)["effort"], "high");
    run["runtimeIdentity"] = Value::Null;
    assert!(summarize_run(&run)["model"].is_null());
    run["runId"] = json!("next");
    assert!(current_failure(&doc, &run).is_some());
    for s in ["running", "result_ready", "accepted"] {
        run["hostStatus"] = json!(s);
        assert!(current_failure(&doc, &run).is_none());
    }
}

#[test]
fn r43_matter_list_65_batched_parity_and_activity_limit() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let ws = "ws-bench-65";
    let service = MatterService::fixture(home, ws);
    let mut first_id = String::new();
    for i in 0..65usize {
        let brief = Brief {
            title: format!("Task #{i}"),
            goal: "Benchmark batched matter listing".to_owned(),
            constraints: Vec::new(),
            done_means: DoneMeans::Text("done".to_owned()),
        };
        let created = service
            .create(ws, &format!("op-create-{i}"), Actor::User, brief)
            .unwrap();
        let mid = created.receipt["matterId"].as_str().unwrap().to_owned();
        if i == 0 {
            first_id = mid;
        }
    }

    // Verify batched list matches per-row `row_summary` and measure wall latency.
    let page = ListPage {
        limit: Some(100),
        delivered_limit: Some(100),
        ..ListPage::default()
    };
    let t0 = std::time::Instant::now();
    let listed = service.list(ws, &page).unwrap();
    let list_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    let total = listed["needsYou"].as_array().unwrap().len()
        + listed["active"].as_array().unwrap().len()
        + listed["delivered"].as_array().unwrap().len()
        + listed["cancelled"].as_array().unwrap().len();
    assert_eq!(total, 65);
    eprintln!("BENCH project_matter_list_65: {list_ms:.2}ms (total={total})");

    // Verify single-row parity between batched list entry and direct `row_summary`.
    service
        .read(ws, |read| {
            let read = read.unwrap();
            let row = read.get(&first_id).unwrap();
            let direct = row_summary(home, ws, Some(read), &row).unwrap();
            let from_list = listed["needsYou"]
                .as_array()
                .unwrap()
                .iter()
                .chain(listed["active"].as_array().unwrap().iter())
                .find(|item| item["matterId"] == first_id)
                .unwrap();
            assert_eq!(from_list["matterId"], direct["matterId"]);
            assert_eq!(from_list["status"], direct["status"]);
            assert_eq!(from_list["lifecycleState"], direct["lifecycleState"]);
            assert_eq!(from_list["runCount"], direct["runCount"]);
            assert_eq!(from_list["latestSeq"], direct["latestSeq"]);
            assert_eq!(from_list["presentation"], direct["presentation"]);
            Ok(())
        })
        .unwrap();

    // Verify `activity_limit` genuinely caps `project.matter.get` response activities.
    let db = rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
    for i in 1..=12u32 {
        db.execute(
            "INSERT INTO matter_activities(matter_id,activity_id,seq,kind,actor_kind,body,payload_json,operation_id,created_at)
             VALUES(?1,?2,?3,'comment','user',?4,'{}',?5,'2026-12-23T00:00:00Z')",
            rusqlite::params![
                first_id,
                format!("act-bench-{i}"),
                i64::from(i + 10),
                format!("Step {i}"),
                format!("op-act-{i}"),
            ],
        )
        .unwrap();
    }
    db.execute(
        "UPDATE matters SET activity_seq=22 WHERE matter_id=?1",
        [&first_id],
    )
    .unwrap();
    drop(db);
    let detail = service
        .get(
            ws,
            &first_id,
            &DetailPage {
                activity_limit: Some(5),
                ..DetailPage::default()
            },
        )
        .unwrap();
    assert_eq!(detail["activities"].as_array().unwrap().len(), 5);
    assert_eq!(detail["activityPage"]["items"].as_array().unwrap().len(), 5);
}
