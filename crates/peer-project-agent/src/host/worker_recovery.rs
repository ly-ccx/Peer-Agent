//! Startup recovery accepts a report only from the already committed worker
//! history. Model prose alone cannot establish a successful terminal event.
use super::*;
use peer_runtime::harness::{HarnessRole, HarnessTranscript};
use peer_store::{MatterFileError, MatterFiles, WrittenArtifact, matter::v10 as db};

impl NativeProjectHost {
    pub(super) fn recover_worker_results(&self, w: &str) -> Result<(), ProjectError> {
        let Some(profile) = self.profiles.read(w).filter(BotProfile::is_active) else {
            return Ok(());
        };
        let mut fg = foreground::Foreground::open(self, &profile)?;
        let candidates = fg
            .kernel
            .unconfirmed_workers(w, &fg.bot, &fg.logical)
            .map_err(foreground::error)?;
        if candidates.is_empty() {
            return Ok(());
        }
        let actor = db::actor_for(self.data_home())
            .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
        for candidate in candidates {
            let report;
            let resolution = if candidate.read_only {
                report = self.recover_report(w, &candidate);
                match report.as_ref() {
                    Some(a) => db::WorkerResolution::RecoveredReport(a),
                    None => db::WorkerResolution::InterruptedReader,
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
            m["id"] == name && m["role"] == "assistant" && m["turnId"] == identity.turn_id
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
