use super::*;

impl MatterService {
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
}
