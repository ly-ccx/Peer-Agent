use super::*;

impl MatterService {
    pub fn matter_resolve(&self, scope: &str, args: &Value) -> Result<Value> {
        self.matter_resolve_with_fingerprint(scope, args, None, None)
    }

    pub(super) fn matter_resolve_with_fingerprint(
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
}
