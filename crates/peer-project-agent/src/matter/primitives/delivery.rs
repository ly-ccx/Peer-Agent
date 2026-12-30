use super::*;

impl MatterService {
    fn check_code_patch_worktree_clean(
        &self,
        id: &str,
        run_id: &str,
        doc: &Value,
        args: &Value,
    ) -> Result<()> {
        if args["allowUncommitted"].as_bool() == Some(true)
            || args["allow_uncommitted"].as_bool() == Some(true)
        {
            return Ok(());
        }
        if doc["deliveryContract"].as_str() != Some("code_patch") {
            return Ok(());
        }
        let meta = self.meta(id, run_id);
        let Some(wt) = meta["worktree"].as_str().filter(|s| !s.trim().is_empty()) else {
            return Ok(());
        };
        let wt_path = std::path::Path::new(wt);
        if !wt_path.is_dir() {
            return Ok(());
        }
        let out = std::process::Command::new("git")
            .args(["status", "--porcelain=v1"])
            .current_dir(wt_path)
            .output();
        if let Ok(output) = out
            && output.status.success()
            && !String::from_utf8_lossy(&output.stdout).trim().is_empty()
        {
            return Err(MatterError::Rejected("UNCOMMITTED_WORKTREE_CHANGES"));
        }
        Ok(())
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
        let doc = self
            .store
            .require(scope, peer_store::matter::MatterQuery::get(id))?;
        self.require_query(
            scope,
            peer_store::matter::MatterQuery::has_unreconciled_fence(id),
        )
        .and_then(crate::orchestration::workbench::check_fence)?;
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
        if !auto && !late {
            self.check_code_patch_worktree_clean(id, &run_id, &doc, args)?;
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
        if let Ok(doc) = self
            .store
            .require(scope, peer_store::matter::MatterQuery::get(id))
        {
            self.check_code_patch_worktree_clean(id, run, &doc, args)?;
        }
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
            // The public address is the session. The active slot and its
            // fencing token name the physical run for this epoch.
            let bound = if fencing_token.is_some() {Some(tx.run(id,run,epoch)?)}else{None};
            if let Some(token) = fencing_token {
                let physical = bound.as_ref().and_then(|r|r["runId"].as_str())
                    .ok_or(MatterError::Rejected("LEASE_REQUIRED"))?;
                if !tx.worker_run_lease_is_current(id, run, epoch, token, now_ms())?
                    || meta["epoch"].as_u64() != Some(epoch)
                    || meta["leaseToken"].as_i64() != Some(token)
                    // The dossier path binds runs in the registry, and does not
                    // assign the collaboration bus's single active-run pointer.
                    || doc["activeRunId"].as_str().is_some_and(|active| active != physical)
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
            // diff.json is not versioned like report.vN.md. Keep the registry
            // keyed by thread but never overwrite an earlier physical run's file.
            let diff_run = bound.as_ref().and_then(|r|r["runId"].as_str()).unwrap_or(run);
            let diff_file = files.write_run_diff(id, diff_run, &diff_text).map_err(file_error)?;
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
            let mut run_doc = match bound.map_or_else(||tx.run(id,run,epoch),Ok) {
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
}
