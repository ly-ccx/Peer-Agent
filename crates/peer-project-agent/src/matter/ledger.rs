use super::*;
use crate::SessionSupervisor;
use peer_protocol::project_matter::{
    MatterExternalLink, MatterExternalLinkInput, MatterWaitInput, MatterWaitState,
};

impl MatterService {
    pub fn set_waiting_user(
        &self,
        scope: &str,
        operation_id: &str,
        id: &str,
        versions: MatterVersions,
        wait: Option<MatterWaitInput>,
    ) -> Result<MatterCommit> {
        self.set_external_wait(&user_operation(scope, operation_id), id, versions, wait)
    }

    pub(super) fn set_external_wait(
        &self,
        op: &Operation<'_>,
        id: &str,
        versions: MatterVersions,
        wait: Option<MatterWaitInput>,
    ) -> Result<MatterCommit> {
        if let Some(wait) = &wait {
            validate_text(&wait.reason, 1000)?;
            if let Some(source) = &wait.wake_source {
                validate_key(source)?;
            }
            if let Some(reference) = &wait.external_ref {
                validate_text(reference, 1000)?;
            }
        }
        self.mutate(
            op,
            &json!([
                "set_waiting",
                id,
                versions.revision,
                versions.brief_revision,
                wait
            ]),
            |tx| {
                let mut doc = checked(tx, id, versions)?;
                require_active(&doc)?;
                if unresolved_decision(&doc) || doc["otherHumanGate"] == true {
                    return Err(MatterError::Rejected("DECISION_PENDING"));
                }
                if tx.has_unsettled_execution(id)? {
                    return Err(MatterError::Rejected("SETTLEMENT_PENDING"));
                }
                if let Some(wait) = wait {
                    let source = WakeSource {
                        kind: WakeKind::External,
                        r#ref: op.id.to_owned(),
                    };
                    set_state(
                        &mut doc,
                        Status::Waiting,
                        Some(&Waiting {
                            reason: wait.reason.clone(),
                            source,
                        }),
                    )?;
                    doc["waitingOn"] = json!(MatterWaitState {
                        reason: wait.reason,
                        wake_source: wait.wake_source,
                        external_ref: wait.external_ref,
                        since: now(),
                    });
                } else {
                    if doc["waiting"]["source"]["kind"] != "external" {
                        return Err(MatterError::Rejected("MATTER_NOT_WAITING_EXTERNALLY"));
                    }
                    set_state(&mut doc, Status::InProgress, None)?;
                }
                let activity = op.record(
                    tx,
                    &doc,
                    "status_changed",
                    "",
                    json!({"status":doc["status"], "waitingOn":doc["waitingOn"]}),
                )?;
                if doc["status"] == "in_progress" {
                    tx.notify_task(
                        id,
                        &activity.activity_id,
                        &json!({"wakeKind":"matter_wait_source", "source":{"kind":"external"}}),
                    )?;
                }
                bump(&mut doc, true);
                tx.replace(id, versions, &doc)?;
                Ok(receipt(&doc, &activity))
            },
        )
    }

    pub fn link_external_user(
        &self,
        scope: &str,
        operation_id: &str,
        id: &str,
        versions: MatterVersions,
        link: MatterExternalLinkInput,
    ) -> Result<MatterCommit> {
        self.link_external(&user_operation(scope, operation_id), id, versions, link)
    }

    pub(super) fn link_external(
        &self,
        op: &Operation<'_>,
        id: &str,
        versions: MatterVersions,
        mut link: MatterExternalLinkInput,
    ) -> Result<MatterCommit> {
        validate_text(&link.label, 240)?;
        validate_text(&link.state, 160)?;
        validate_text(&link.url, 2048)?;
        let url = url::Url::parse(&link.url).map_err(|_| invalid())?;
        if !matches!(url.scheme(), "https" | "http")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query_pairs().any(|(name, _)| {
                let name = name.to_ascii_lowercase();
                name.contains("token")
                    || name.contains("secret")
                    || name.contains("signature")
                    || matches!(name.as_str(), "key" | "auth" | "password" | "code")
            })
        {
            return Err(invalid());
        }
        link.url = url.into();
        self.mutate(
            op,
            &json!([
                "link_external",
                id,
                versions.revision,
                versions.brief_revision,
                link
            ]),
            |tx| {
                let mut doc = checked(tx, id, versions)?;
                require_active(&doc)?;
                let mut links: Vec<MatterExternalLink> = doc
                    .get("externalLinks")
                    .cloned()
                    .map(parse)
                    .transpose()?
                    .unwrap_or_default();
                let added = MatterExternalLink {
                    link,
                    updated_at: now(),
                };
                if let Some(previous) = links.iter_mut().find(|entry| {
                    entry.link.kind == added.link.kind && entry.link.url == added.link.url
                }) {
                    *previous = added.clone();
                } else {
                    if links.len() >= 100 {
                        return Err(MatterError::Rejected("EXTERNAL_LINKS_LIMIT"));
                    }
                    links.push(added.clone());
                }
                doc["externalLinks"] = json!(links);
                let activity = op.record(tx, &doc, "external_linked", "", json!(added))?;
                bump(&mut doc, true);
                tx.replace(id, versions, &doc)?;
                Ok(receipt(&doc, &activity))
            },
        )
    }

    pub(crate) fn record_external_progress(
        &self,
        scope: &str,
        id: &str,
        operation_id: &str,
        args: &Value,
        cancel: &peer_runtime::CancellationToken,
    ) -> Result<Value> {
        let op = Operation {
            scope,
            id: operation_id,
            actor: Actor::Host,
            memory_refs: &[],
        };
        let body = args["summary"].as_str().unwrap_or_default();
        let links = args["candidateLinks"].as_array().ok_or_else(invalid)?;
        let payload = json!({"source":"untrusted_external_agent","candidateLinks":links});
        let commit = self.mutate(
            &op,
            &json!(["external_progress", id, body, payload]),
            |tx| {
                if cancel.is_cancelled() {
                    return Err(MatterError::Rejected("CANCELLED"));
                }
                let mut doc = tx.get(id)?;
                require_active(&doc)?;
                let version = current_versions(&doc);
                let entry = op.record(tx, &doc, "external_progress", body, payload)?;
                bump(&mut doc, true);
                tx.replace(id, version, &doc)?;
                Ok(receipt(&doc, &entry))
            },
        )?;
        Ok(commit.receipt)
    }

    pub fn preview_close(&self, scope: &str, id: &str) -> Result<Value> {
        let ((doc, facts), receipt) =
            self.projection_input(scope, peer_store::matter::MatterQuery::close_preview(id))?;
        let tx = &facts;
        require_active(&doc)?;
        let blockers = self.closing_blockers(tx, &doc, true)?;
        Ok(receipt.adopt(json!({
            "ok": true, "version": 1, "matterId": id, "revision": doc["revision"],
            "briefRevision": doc["briefRevision"], "closingBlockers": blockers,
        }))?)
    }

    pub fn close_user(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        operation_id: &str,
        id: &str,
        versions: MatterVersions,
        mut input: CloseInput,
    ) -> Result<MatterCommit> {
        if input.reconcile_unknown && !input.force {
            return Err(invalid());
        }
        if input.force {
            let provided = input
                .force_reason
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty());
            let default_reason = if input.reconcile_unknown {
                "人工核对并关闭"
            } else {
                "用户手动结案"
            };
            input.force_reason = Some(provided.unwrap_or(default_reason).to_owned());
        } else if input.force_reason.is_some() {
            return Err(invalid());
        }
        let CloseInput {
            summary,
            force,
            force_reason,
            reconcile_unknown,
        } = &input;
        if let Some(summary) = summary {
            validate_text(summary, MAX_TEXT)?;
        }
        if let Some(reason) = force_reason {
            validate_text(reason, MAX_TEXT)?;
        }
        let _transition = supervisor.transition_lock_for_matter()?;
        let live_sessions: std::collections::HashSet<String> = if *reconcile_unknown {
            supervisor
                .list_sessions(scope)
                .into_iter()
                .filter(|s| {
                    matches!(
                        s.status.as_str(),
                        "queued" | "starting" | "running" | "verifying"
                    )
                })
                .map(|s| s.session_id)
                .collect()
        } else {
            std::collections::HashSet::new()
        };
        let op = user_operation(scope, operation_id);
        self.mutate(&op, &json!(["close", id, versions.revision, versions.brief_revision, input]), |tx| {
            let mut doc = checked(tx, id, versions)?;
            if *force && !*reconcile_unknown && (doc["status"]=="cancelled" || doc["cancelSettling"]==true){return Ok(cancel_ack(&doc))}
            if *reconcile_unknown {
                if tx.is_workspace_quarantined()? {
                    return Err(MatterError::Rejected("WORKSPACE_QUARANTINED"));
                }
                let is_active = !matches!(doc["status"].as_str(), Some("delivered" | "cancelled"));
                let is_legacy_delivered = doc["status"].as_str() == Some("delivered")
                    && tx.has_legacy_closeable_state(id)?;
                if !is_active && !is_legacy_delivered {
                    return Err(MatterError::Rejected("MATTER_NOT_ACTIVE"));
                }
                let runs = tx.runs(id, 0, 100, false)?;
                if runs.iter().any(|r| {
                    r["sessionId"]
                        .as_str()
                        .is_some_and(|sid| live_sessions.contains(sid))
                }) {
                    return Err(MatterError::Rejected("ACTIVE_RUN_PRESENT"));
                }
            } else {
                require_active(&doc)?;
            }
            let mut blockers = self.closing_blockers(tx, &doc, true)?;
            let activity = if let Some(reason) = force_reason {
                if *reconcile_unknown {
                    let now_iso = now();
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    let reconciled_count = tx
                        .reconcile_unknown_matter_state(id, operation_id, reason, now_ms, &now_iso)
                        .map_err(|err| match err {
                            MatterStoreError::Unavailable => {
                                MatterError::Rejected("ACTIVE_RUN_PRESENT")
                            }
                            other => MatterError::Store(other),
                        })?;
                    doc["activeRunId"] = Value::Null;
                    doc["cancelReason"] = json!(reason);
                    doc["cancelSettling"] = json!(false);
                    let audit = json!({
                        "forceReason": reason,
                        "reconciledUnknown": true,
                        "reconciledCount": reconciled_count,
                        "closingBlockers": blockers,
                        "cancelSettling": false
                    });
                    let activity = op.record(tx, &doc, "matter_force_closed", reason, audit)?;
                    finalize_cancel(&mut doc)?;
                    activity
                } else {
                    tx.cancel_pending_notices(id)?;
                    tx.cancel_blocked_preparations(id)?;
                    let settling = tx.has_unsettled_execution(id)? || tx.has_unreconciled_fence(id)?;
                    finalize_cancel(&mut doc)?;
                    doc["cancelReason"] = json!(reason);
                    doc["cancelSettling"] = json!(settling);
                    let audit = json!({"forceReason":reason, "closingBlockers":blockers, "cancelSettling":settling});
                    let activity = op.record(tx, &doc, "matter_force_closed", reason, audit)?;
                    if settling {
                        tx.request_stop(id, &activity.activity_id)?;
                    }
                    activity
                }
            } else {
                if !blockers.is_empty() {
                    return Err(MatterError::ClosingBlocked(blockers));
                }
                let summary = summary.as_deref().unwrap_or(doc["title"].as_str().ok_or_else(invalid)?).to_owned();
                let request = DeliveryRequest {
                    summary: summary.clone(),
                    review_id: doc["review"]["reviewId"].as_str().map(str::to_owned),
                    session_id: None,
                    follow_up_epoch: None,
                };
                let delivery = if request.review_id.is_some() {
                    match self.review_delivery(supervisor, tx, &mut doc, &request) {
                        Err(MatterError::Rejected("SESSION_ACCEPTANCE_REQUIRED")) => {
                            blockers.push(MatterClosingBlocker::MissingAcceptance);
                            return Err(MatterError::ClosingBlocked(blockers));
                        }
                        result => result?,
                    }
                } else {
                    execution::waived_delivery(tx, &doc, &request)?
                };
                let activity = Self::record_delivery(&op, tx, &mut doc, &summary, delivery)?;
                set_state(&mut doc, Status::Delivered, None)?;
                activity
            };
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            let mut response = receipt(&doc, &activity);
            if *force {
                response["closingBlockers"] = json!(blockers);
                response["cancelSettling"] = doc["cancelSettling"].clone();
            }
            Ok(response)
        })
    }

    pub(super) fn closing_blockers(
        &self,
        tx: &dyn ReviewSource,
        doc: &Value,
        criteria: bool,
    ) -> Result<Vec<MatterClosingBlocker>> {
        let id = matter_id(doc)?;
        let mut blockers = Vec::new();
        if doc["status"] == "waiting"
            && let Some(reason) = doc["waitingOn"]["reason"]
                .as_str()
                .or_else(|| doc["waiting"]["reason"].as_str())
        {
            blockers.push(MatterClosingBlocker::ExternalWait {
                reason: reason.to_owned(),
            });
        }
        if tx.has_unsettled_execution(id)? {
            let mut offset = 0;
            loop {
                let runs = tx.runs(id, offset, 100, true)?;
                let count = runs.len() as u32;
                for run in runs {
                    blockers.push(MatterClosingBlocker::ActiveRun {
                        session_id: run["sessionId"].as_str().ok_or_else(invalid)?.to_owned(),
                        follow_up_epoch: run["followUpEpoch"].as_u64().unwrap_or_default(),
                        state: run["state"].as_str().ok_or_else(invalid)?.to_owned(),
                    });
                }
                if count < 100 {
                    break;
                }
                offset += count;
            }
            if !blockers
                .iter()
                .any(|blocker| matches!(blocker, MatterClosingBlocker::ActiveRun { .. }))
                || tx.has_dispatch_intent(id)?
            {
                blockers.push(MatterClosingBlocker::PendingSettlement);
            }
        }
        if let Some(request_id) = doc["needsYouDecision"]["requestId"]
            .as_str()
            .filter(|_| unresolved_decision(doc))
        {
            blockers.push(MatterClosingBlocker::PendingDecision {
                request_id: request_id.to_owned(),
            });
        }
        if doc["otherHumanGate"] == true || (doc["needsYou"] == true && !unresolved_decision(doc)) {
            blockers.push(MatterClosingBlocker::PendingApproval);
        }
        if criteria {
            let mut effective = doc.clone();
            self.project_effective_review(tx, &mut effective);
            let done = normalized_criteria(&parse(effective["doneMeans"].clone())?);
            for criterion in done.as_array().ok_or_else(invalid)? {
                if criterion["status"] == "open"
                    || (criterion["status"] == "met"
                        && effective["review"]["candidateAvailable"] != true)
                    || (criterion["status"] == "waived"
                        && !criterion["waiverReceiptRef"].is_string())
                {
                    blockers.push(MatterClosingBlocker::UnmetCriterion {
                        criterion_id: criterion["id"].as_str().ok_or_else(invalid)?.to_owned(),
                        text: criterion["text"].as_str().ok_or_else(invalid)?.to_owned(),
                    });
                }
            }
        }
        Ok(blockers)
    }

    pub(super) fn record_delivery(
        op: &Operation<'_>,
        tx: &MatterWrite<'_>,
        doc: &mut Value,
        summary: &str,
        delivery: Value,
    ) -> Result<Activity> {
        doc["delivery"] = delivery.clone();
        let id = matter_id(doc)?;
        tx.retire_delivery_notices(id)?;
        tx.cancel_blocked_preparations(id)?;
        let activity = op.record(tx, doc, "delivered", summary, delivery.clone())?;
        tx.publish_card(id, &activity.activity_id, "delivery", &delivery)?;
        if delivery["review"]["candidateVersion"]["kind"] != "direct"
            && delivery["evidenceRefs"]
                .as_array()
                .is_some_and(|refs| !refs.is_empty())
        {
            tx.queue_memory_delivery(id, &activity.activity_id, &delivery)?;
        }
        Ok(activity)
    }
}

fn user_operation<'a>(scope: &'a str, id: &'a str) -> Operation<'a> {
    Operation {
        scope,
        id,
        actor: Actor::User,
        memory_refs: &[],
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseInput {
    pub summary: Option<String>,
    #[serde(default)]
    pub force: bool,
    pub force_reason: Option<String>,
    #[serde(default)]
    pub reconcile_unknown: bool,
}
