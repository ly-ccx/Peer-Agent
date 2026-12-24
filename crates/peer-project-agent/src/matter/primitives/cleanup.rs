use super::*;

impl MatterService {
    pub(super) fn spill_detail(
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

    pub(super) fn collect_diff(&self, meta: &Value) -> crate::worktree::StructuredWorktreeDiff {
        let Some(path) = meta["worktree"].as_str() else {
            return crate::worktree::StructuredWorktreeDiff::unavailable("", "no_worktree");
        };
        let base = meta["baseSha"].as_str().unwrap_or("");
        GoalWorktreeAdapter::new(&self.home, None).collect_structured_diff(Path::new(path), base)
    }

    pub(super) fn cleanup_runs(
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

    pub(super) fn cleanup_worktrees(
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
}
