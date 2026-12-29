//! Startup recovery accepts a report only from the already committed worker
//! history. Model prose alone cannot establish a successful terminal event.
use super::*;
use peer_runtime::harness::{HarnessRole, HarnessTranscript};
use peer_store::{MatterFileError, MatterFiles, WrittenArtifact, matter::v10 as db};

impl NativeProjectHost {
    pub(super) fn recover_worker_results(&self, w: &str) -> Result<(), ProjectError> {
        self.recover_worker_results_for(w, None)
    }

    pub(super) fn recover_worker_results_for(
        &self,
        w: &str,
        just_ended: Option<&Value>,
    ) -> Result<(), ProjectError> {
        let Some(profile) = self.profiles.read(w).filter(BotProfile::is_active) else {
            return Ok(());
        };
        let mut fg = foreground::Foreground::open(self, &profile)?;
        let actor = db::actor_for(self.data_home())
            .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
        if just_ended.is_none() {
            let reports = actor
                .restore_confirmed_reports(fg.fence(self, w)?, &fg.bot, &fg.logical)
                .map_err(foreground::error)?;
            if !reports.is_empty() {
                self.notify_matters(
                    w,
                    reports.iter().map(|(id, rev)| (id.as_str(), *rev as u64)),
                );
            }
        }
        let candidates = fg
            .kernel
            .unconfirmed_workers(w, &fg.bot, &fg.logical)
            .map_err(foreground::error)?;
        if candidates.is_empty() {
            return Ok(());
        }
        for candidate in candidates {
            if let Some(plan) = just_ended {
                let origin = &plan["delegationOrigin"];
                if !candidate.released_reader()
                    || plan["planId"] != candidate.plan
                    || origin["sessionId"] != candidate.session
                    || origin["matterId"] != candidate.matter
                    || origin["followUpEpoch"].as_i64().unwrap_or_default() != candidate.epoch
                    || !origin["executionGeneration"].is_string()
                    || !serde_json::from_str::<Value>(&candidate.resume).is_ok_and(|resume| {
                        resume["executionGeneration"] == origin["executionGeneration"]
                            && resume["initialAttemptId"] == origin["initialAttemptId"]
                    })
                {
                    continue;
                }
            }
            let report;
            let resolution = if candidate.read_only {
                report = self.recover_report(w, &candidate);
                if candidate.released_reader() {
                    db::WorkerResolution::ReleasedReader {
                        candidate: &candidate,
                        report: report.as_ref(),
                    }
                } else {
                    match report.as_ref() {
                        Some(a) => db::WorkerResolution::RecoveredReport(a),
                        None => db::WorkerResolution::InterruptedReader,
                    }
                }
            } else {
                if candidate.isolation != "worktree" {
                    continue;
                }
                // A clean Git tree says nothing about an outstanding external
                // command. Preserve the independent execution fence on error.
                match self
                    .conversations()
                    .read_conversation_execution(&candidate.session)
                {
                    Ok(Some(run))
                        if run.valid()
                            && run.stop.is_some()
                            && run.pending_tools.is_empty()
                            && run.handles.is_empty() => {}
                    Ok(None) => {}
                    _ => continue,
                }
                let Some(resources) = candidate
                    .binding
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                else {
                    continue;
                };
                let binding = &resources["deliveryBinding"];
                let Some(workspace) = self.registry.get(w)? else {
                    continue;
                };
                if !crate::worktree::verify_target(
                    self.data_home(),
                    Path::new(&workspace.path),
                    binding,
                ) || crate::worktree::candidate_gate_head(binding)
                    != Err(peer_protocol::verification::worktree_gate::NO_CODE_CHANGES)
                {
                    continue;
                }
                db::WorkerResolution::CleanCheckout
            };
            let fence = fg.fence(self, w)?;
            let key = format!(
                "recover-worker:{}:{}:{}",
                candidate.run, candidate.epoch, candidate.revision
            );
            match actor.reconcile_worker(
                db::Operation { fence, key: &key },
                &fg.bot,
                &fg.logical,
                &candidate.matter,
                candidate.revision,
                resolution,
            ) {
                Ok(_) => self.notify_matters(
                    w,
                    std::iter::once((candidate.matter.as_str(), (candidate.revision + 1) as u64)),
                ),
                Err(db::Error::Conflict) => continue,
                Err(e) => return Err(foreground::error(e)),
            }
        }
        Ok(())
    }

    fn recover_report(&self, w: &str, c: &db::UnconfirmedWorker) -> Option<WrittenArtifact> {
        let resume: Value = serde_json::from_str(&c.resume).ok()?;
        let admission = &resume["runtimeAdmission"];
        let identity: peer_protocol::runtime_harness::RuntimeFrozenIdentity =
            serde_json::from_value(admission["identity"].clone()).ok()?;
        if admission["epoch"] != c.epoch
            || !admission["generation"].is_string()
            || admission["generation"] != resume["executionGeneration"]
            || resume["workerConversationId"] != c.session
            || identity.run_id != c.plan
            || identity.attempt_id != resume["initialAttemptId"]
        {
            return None;
        }
        let receipt = HarnessTranscript::new(
            self.data_home(),
            &c.session,
            w,
            Some(&c.matter),
            HarnessRole::Worker,
        )
        .receipt(&identity)
        .ok()??;
        if receipt["phase"] != "terminal" || receipt["status"] != "completed" {
            return None;
        }
        let name = format!("external-worker-{}", identity.attempt_id);
        let snapshot = self
            .conversations()
            .read_committed_message(&c.session, &name)
            .ok()?;
        let msg = snapshot.history.messages.iter().find(|m| {
            m["id"] == name
                && m["role"] == "assistant"
                && m["turnId"] == identity.turn_id
                && m["interrupted"] != true
                && !m["streamFailure"].is_object()
                && (!c.released_reader() || m["runtimeIdentity"] == serde_json::json!(identity))
        })?;
        let last = msg["segments"].as_array()?.last()?;
        if last["type"] != "text" {
            return None;
        }
        let body = last["content"].as_str()?.trim();
        if body.is_empty() || crate::supervisor::gate::error_envelope(body) {
            return None;
        }
        crate::matter::spec_files::validate_artifact_text(body, "reportBody").ok()?;
        let files = MatterFiles::new(self.data_home());
        let version = u64::try_from(c.epoch).ok()?.checked_add(1)?;
        for file in ["report.md".into(), format!("report.v{version}.md")] {
            let path = format!("runs/{}/{file}", c.session);
            match files.read_artifact_slice(
                &c.matter,
                &path,
                0,
                peer_store::MAX_MATTER_ARTIFACT_BYTES,
            ) {
                Err(MatterFileError::NotFound) => {}
                Ok(slice) if slice.bytes == body.as_bytes() => {}
                _ => return None,
            }
        }
        files
            .write_run_report(&c.matter, &c.session, version, body)
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn released_reader_never_hangs_or_replays_after_a_terminal_receipt() {
        for (saved, mismatched) in [(false, false), (true, true), (true, false)] {
            let home = tempfile::tempdir().unwrap();
            let workspace = tempfile::tempdir().unwrap();
            let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
            let (entry, profile) = host.bind_workspace(workspace.path(), None).unwrap();
            let scope = &entry.workspace_id;
            host.ensure_lease(scope).unwrap();
            let bot = profile.registration_id.as_deref().unwrap();
            let logical = host.logical_main(&profile).unwrap();
            let opened = crate::matter::MatterService::new(home.path()).dispatch_supervised(
                host.supervisor(), &crate::matter::LiveDispatch {
                    scope,workspace:workspace.path(),conversation_id:&logical,
                    anchors:&["input".into()],holds_lease:true
                }, &json!({"operationId":"dispatch","title":"Review","goal":"Review the work",
                    "doneMeans":"Report collected","deliveryContract":"research_report",
                    "specBody":"Read the current facts.","workspaceMode":"read_only","isolation":"none"})
            ).unwrap();
            let run = opened["runId"].as_str().unwrap();
            let matter = opened["matterId"].as_str().unwrap();
            let start = chrono::Utc::now().timestamp_millis();
            let store = peer_store::matter::MatterStore::new(home.path());
            let lease = store
                .acquire_worker_run_lease(scope, matter, run, 0, start)
                .unwrap();
            let mut plan = host.supervisor().find_plan_by_session(scope, run).unwrap();
            let id = plan["planId"].clone();
            let o = &mut plan["delegationOrigin"];
            let who: peer_protocol::runtime_harness::RuntimeFrozenIdentity =
                serde_json::from_value(json!({
                    "runRuntimeKind":"codex","runtimeInstanceId":"codex","runId":id,
                    "turnId":"turn95","attemptId":o["initialAttemptId"]
                }))
                .unwrap();
            o["runtimeAdmission"] =
                json!({"identity":who,"generation":o["executionGeneration"],"epoch":0});
            o["workerConversationId"] = json!(run);
            o["phase"] = json!("running");
            host.supervisor().save_plan_json(&plan).unwrap();
            let digest = peer_protocol::javascript_json_digest(&json!([
                who.runtime_instance_id,
                who.run_id,
                who.attempt_id
            ]))
            .unwrap();
            let at = crate::now_iso();
            host.conversations().append_message_idempotent(run,&json!({
                "id":format!("harness-terminal-{digest}"),"kind":"direct_tool_step",
                "role":"assistant","turnId":"turn95","content":"","runtimeIdentity":who,
                "runtimeProtocol":{"phase":"terminal","status":"completed","sessionId":"fixture"}
            }),&at,None).unwrap();
            if saved {
                host.conversations().append_message_idempotent(run,&json!({
                    "id":format!("external-worker-{}",who.attempt_id),"role":"assistant",
                    "turnId":"turn95","runtimeIdentity":if mismatched {json!({"attemptId":"foreign"})} else {json!(who)},"content":"Recovered report.",
                    "segments":[{"type":"text","content":"Recovered report."}]
                }),&at,None).unwrap();
            }
            let snapshot = || {
                db::MatterKernelV10::open_live(home.path())
                    .unwrap()
                    .read_bot_projection_snapshot(scope, bot, &logical, None, 32)
                    .unwrap()
            };
            host.recover_worker_results(scope).unwrap();
            assert!(
                snapshot().results.is_empty(),
                "active lease must be left alone"
            );
            store
                .release_run_lease(scope, run, lease.fencing_token, start + 10)
                .unwrap();
            host.recover_workspace_barrier(scope, &tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();
            let after = snapshot();
            assert_eq!(after.runs[0].state, "settled");
            assert_eq!(after.results.len(), 1);
            assert_eq!(
                after.results[0].execution_outcome,
                if saved && !mismatched {
                    "completed"
                } else {
                    "interrupted"
                }
            );
            assert_eq!(after.results[0].verification_status, "skipped");
            assert_eq!(after.mailbox.len(), 1);
            assert_eq!(after.mailbox[0].kind, "settled");
            host.recover_worker_results(scope).unwrap();
            assert_eq!(snapshot().mailbox.len(), 1);
            assert_eq!(snapshot().results[0].result_id, after.results[0].result_id);
            assert_eq!(
                store
                    .latest_matter_artifacts(scope, matter)
                    .unwrap()
                    .iter()
                    .any(|a| a.kind == "report"),
                saved && !mismatched
            );
            let sessions = host.supervisor().checked_bot_sessions(Some(scope)).unwrap();
            assert!(
                !sessions
                    .get(scope)
                    .into_iter()
                    .flatten()
                    .any(|s| s.session_id == run
                        && matches!(
                            s.status.as_str(),
                            "running" | "starting" | "queued" | "executing"
                        ))
            );
            if !saved || mismatched {
                let kernel = db::MatterKernelV10::open_live_readonly(home.path()).unwrap();
                let projection = crate::vnext::projection::read(
                    &kernel,
                    crate::vnext::projection::Main {
                        workspace: scope,
                        bot,
                        logical: &logical,
                    },
                    &peer_protocol::projection::ReadProjectionV1Request {
                        workspace_id: scope.to_string(),
                        bot_id: bot.into(),
                        logical_conversation_id: logical.clone(),
                        limit: 512,
                        after_seq: None,
                        cursor: None,
                        locale: "zh".into(),
                    },
                    vec![],
                )
                .unwrap();
                let item = projection
                    .items
                    .iter()
                    .find(|item| item.matter_id == matter)
                    .unwrap();
                assert_eq!(item.presentation.badge_label.zh, "执行中断");
                assert!(
                    item.presentation
                        .detail_line
                        .as_ref()
                        .is_some_and(|line| line.zh.contains("未能确认报告")),
                    "{:?}",
                    item.presentation
                );
            }
            let next = crate::matter::MatterService::new(home.path()).dispatch_supervised(
                host.supervisor(), &crate::matter::LiveDispatch {
                    scope,workspace:workspace.path(),conversation_id:&logical,
                    anchors:&["second-input".into()],holds_lease:true
                }, &json!({"operationId":"next","title":"Second review","goal":"Review a different file",
                    "doneMeans":"Report collected","deliveryContract":"research_report",
                    "specBody":"Read the second file.","workspaceMode":"read_only","isolation":"none"})
            ).unwrap();
            assert_ne!(next["runId"].as_str().unwrap(), run);
            assert_eq!(snapshot().results.len(), 1);
        }
    }
}
