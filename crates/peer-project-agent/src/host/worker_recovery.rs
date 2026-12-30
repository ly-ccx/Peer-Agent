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
        let candidates = fg
            .kernel
            .unconfirmed_workers(w, &fg.bot, &fg.logical)
            .map_err(foreground::error)?;
        for candidate in candidates {
            if let Some(plan) = just_ended {
                let origin = &plan["delegationOrigin"];
                if (!candidate.released_reader() && candidate.released_write_token().is_none())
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
            let proof;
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
            } else if let Some(token) = candidate.released_write_token() {
                // Release is evidence of relinquished authority, not of success.
                // Never contend with an episode or its verifier.
                let Ok(plan) = self.supervisor.read_plan(&candidate.plan) else {
                    continue;
                };
                if self.supervisor.has_live_host_execution(&plan) {
                    continue;
                }
                proof = self.recover_write(w, &candidate, token);
                db::WorkerResolution::ReleasedWriter {
                    candidate: &candidate,
                    proof: proof.as_ref(),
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
        // Historical parent mail needs the full main timeline. It must not
        // prevent an independent worker from settling its own verified records.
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
        Ok(())
    }

    fn recover_write(
        &self,
        w: &str,
        c: &db::UnconfirmedWorker,
        token: i64,
    ) -> Option<db::ReleasedWriteProof> {
        if c.isolation != "worktree" {
            return None;
        }
        let message = self.completed_message(w, c)?;
        let ended_at = message["workerTiming"]["endedAtMs"].as_i64()?;
        if !c.can_register_write_at(ended_at) {
            return None;
        }
        if let Some(run) = self
            .conversations()
            .read_conversation_execution(&c.session)
            .ok()?
            && !(run.valid()
                && run.stop.is_some()
                && run.pending_tools.is_empty()
                && run.handles.is_empty())
        {
            return None;
        }
        let staged = crate::supervisor::checkpoint::worker_store(self.data_home())
            .require(
                w,
                peer_store::matter::MatterQuery::staged_delivery(
                    &c.session,
                    c.epoch.try_into().ok()?,
                    token,
                ),
            )
            .ok()??;
        let row: Value = serde_json::from_str(&staged).ok()?;
        if row["matterId"] != c.matter || row["runId"] != c.session {
            return None;
        }
        let resources: Value = serde_json::from_str(c.binding.as_deref()?).ok()?;
        let binding = &resources["deliveryBinding"];
        let workspace = self.registry.get(w).ok()??;
        if !crate::worktree::verify_target(self.data_home(), Path::new(&workspace.path), binding) {
            return None;
        }
        let head = crate::worktree::candidate_gate_head(binding).ok()?;
        let report = self.write_recovered(c, row["reportBody"].as_str()?)?;
        Some(db::ReleasedWriteProof {
            report,
            head,
            ended_at,
            candidate_digest: crate::sha256_hex(staged.as_bytes()),
        })
    }

    fn completed_message(&self, w: &str, c: &db::UnconfirmedWorker) -> Option<Value> {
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
                && ((!c.released_reader() && c.released_write_token().is_none())
                    || m["runtimeIdentity"] == serde_json::json!(identity))
        })?;
        Some(msg.clone())
    }

    fn recover_report(&self, w: &str, c: &db::UnconfirmedWorker) -> Option<WrittenArtifact> {
        let msg = self.completed_message(w, c)?;
        let last = msg["segments"].as_array()?.last()?;
        if last["type"] != "text" {
            return None;
        }
        let body = last["content"].as_str()?.trim();
        self.write_recovered(c, body)
    }

    fn write_recovered(&self, c: &db::UnconfirmedWorker, body: &str) -> Option<WrittenArtifact> {
        if body.trim().is_empty() || crate::supervisor::gate::error_envelope(body) {
            return None;
        }
        crate::matter::spec_files::validate_artifact_text(body, "reportBody").ok()?;
        let files = MatterFiles::new(self.data_home());
        recover_versioned_report(
            &files,
            &c.matter,
            &c.session,
            c.epoch,
            c.prior_report.as_ref(),
            body,
        )
    }
}

// report.md is a convenience alias. Recovery may advance it only when the
// prior immutable record is intact and the alias has no unexplained contents.
fn recover_versioned_report(
    files: &MatterFiles,
    matter: &str,
    session: &str,
    epoch: i64,
    prior: Option<&(i64, WrittenArtifact)>,
    body: &str,
) -> Option<WrittenArtifact> {
    let read = |path: &str| {
        files.read_artifact_slice(matter, path, 0, peer_store::MAX_MATTER_ARTIFACT_BYTES)
    };
    let version_path = |v| format!("runs/{session}/report.v{v}.md");
    let (version, old) = if let Some((v, artifact)) = prior {
        if !(1..=epoch).contains(v) || artifact.relative_path != version_path(*v) {
            return None;
        }
        let old = read(&artifact.relative_path).ok()?;
        if old.total_bytes != artifact.bytes
            || old.bytes.len() as u64 != artifact.bytes
            || crate::sha256_hex(&old.bytes) != artifact.sha256
        {
            return None;
        }
        (v.checked_add(1)?, Some(old.bytes))
    } else {
        (1, None)
    };
    let relative_path = version_path(version);
    for (path, alias) in [
        (&relative_path, false),
        (&format!("runs/{session}/report.md"), true),
    ] {
        match read(path) {
            Err(MatterFileError::NotFound) => {}
            Ok(slice)
                if slice.bytes == body.as_bytes()
                    || (alias && old.as_ref() == Some(&slice.bytes)) => {}
            _ => return None,
        }
    }
    let written = files
        .write_run_report(matter, session, version.try_into().ok()?, body)
        .ok()?;
    Some(WrittenArtifact {
        relative_path,
        ..written
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recovery_preserves_versioned_reports_and_refuses_unexplained_files() {
        let home = tempfile::tempdir().unwrap();
        let files = MatterFiles::new(home.path());
        let read = |name: &str| {
            files
                .read_artifact_slice("m", &format!("runs/r/{name}"), 0, 1024)
                .unwrap()
                .bytes
        };
        let write = |version, body| files.write_run_report("m", "r", version, body).unwrap();
        let previous = (
            1,
            WrittenArtifact {
                relative_path: "runs/r/report.v1.md".into(),
                ..write(1, "original")
            },
        );
        // One round had no report. The new file is v2 despite epoch 2.
        let recover = || recover_versioned_report(&files, "m", "r", 2, Some(&previous), "next");
        assert!(recover_versioned_report(&files, "m", "r", 0, Some(&previous), "next").is_none());
        write(3, "foreign alias");
        assert!(recover().is_none());
        assert_eq!(read("report.md"), b"foreign alias");
        write(1, "wrong original");
        assert!(recover().is_none());
        write(1, "original");
        for _ in 0..2 {
            assert_eq!(recover().unwrap().relative_path, "runs/r/report.v2.md");
            assert_eq!(read("report.v1.md"), b"original");
            assert_eq!(read("report.md"), b"next");
            assert_eq!(read("report.v2.md"), b"next");
        }
        write(2, "another submission");
        write(1, "original");
        assert!(recover().is_none());
        assert_eq!(read("report.v2.md"), b"another submission");
        assert_eq!(read("report.md"), b"original");
    }

    #[tokio::test]
    async fn released_reader_never_hangs_or_replays_after_a_terminal_receipt() {
        released_terminal(false).await;
    }

    #[tokio::test]
    async fn released_writer_requires_same_epoch_explicit_submission_and_terminal_receipt() {
        released_terminal(true).await;
    }

    async fn released_terminal(write: bool) {
        use crate::supervisor::isolation_tests::{commit, git, init};
        for (saved, mismatched) in [(false, false), (true, true), (true, false)] {
            let home = tempfile::tempdir().unwrap();
            let workspace = tempfile::tempdir().unwrap();
            if write {
                init(workspace.path());
            }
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
                }, &if write {json!({"operationId":"dispatch","title":"Code","goal":"Fix a file",
                    "doneMeans":"Commit checked","deliveryContract":"code_patch",
                    "specBody":"Update the file.","isolation":"worktree"})} else {json!({"operationId":"dispatch","title":"Review","goal":"Review the work",
                    "doneMeans":"Report collected","deliveryContract":"research_report",
                    "specBody":"Read the current facts.","workspaceMode":"read_only","isolation":"none"})}
            ).unwrap();
            let run = opened["runId"].as_str().unwrap();
            let matter = opened["matterId"].as_str().unwrap();
            let start = chrono::Utc::now().timestamp_millis();
            let store = peer_store::matter::MatterStore::new(home.path());
            let lease = store
                .acquire_worker_run_lease(scope, matter, run, 0, start)
                .unwrap();
            let mut plan = host.supervisor().find_plan_by_session(scope, run).unwrap();
            if write {
                let wt = Path::new(
                    plan["deliveryBinding"]["worktreePath"]
                        .as_str()
                        .expect("worktree"),
                );
                std::fs::write(wt.join("file"), "updated").unwrap();
                git(wt, &["add", "file"]);
                commit(wt, "updated");
                if saved {
                    crate::matter::MatterService::new(home.path()).stage_worker_delivery(scope,&json!({
                        "operationId":"submit","matterId":matter,"runId":run,"shortSummary":"updated","reportBody":"Recovered report."
                    }),0,lease.fencing_token).unwrap();
                }
            }
            let end = chrono::Utc::now().timestamp_millis();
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
            if saved || write {
                host.conversations().append_message_idempotent(run,&json!({
                    "id":format!("external-worker-{}",who.attempt_id),"role":"assistant",
                    "turnId":"turn95","runtimeIdentity":if mismatched {json!({"attemptId":"foreign"})} else {json!(who)},"content":"Recovered report.",
                    "segments":[{"type":"text","content":"Recovered report."}],"workerTiming":{"endedAtMs":end}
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
                .release_run_lease(
                    scope,
                    run,
                    lease.fencing_token,
                    chrono::Utc::now().timestamp_millis(),
                )
                .unwrap();
            if write && !mismatched {
                host.recover_worker_results_for(scope, Some(&plan)).unwrap();
            }
            host.recover_workspace_barrier(scope, &tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();
            let after = snapshot();
            if write && (!saved || mismatched) {
                host.recover_worker_results(scope).unwrap();
                assert_eq!(snapshot().runs[0].state, "effect_unknown");
                assert!(snapshot().results.is_empty());
                continue;
            }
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
            assert_eq!(
                after.results[0].verification_status,
                if write {
                    "infra_unavailable"
                } else {
                    "skipped"
                }
            );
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
