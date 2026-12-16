//! Recovery operates on the original notification, never on a worker operation.
use super::*;
use peer_store::ConversationStore;

pub(super) fn conclusion(text: &str) -> String {
    let first = candidate_review::safe_excerpt(text);
    let last = candidate_review::safe_excerpt(
        text.lines()
            .rev()
            .find(|s| !s.trim().is_empty())
            .unwrap_or_default(),
    );
    if first.is_empty() || last.is_empty() || first.contains(&last) {
        first
    } else {
        format!("{first}\n{last}")
    }
}

fn same_candidate(doc: &Value, run: &Value) -> bool {
    let c = &doc["candidateReview"]["candidate"];
    c["runId"] == run["sessionId"]
        && c["followUpEpoch"] == run["followUpEpoch"]
        && c["resultRevision"] == run["resultRevision"]
}

pub(super) fn has_reply(home: &Path, id: &str, wake: &str, run: &Value) -> Result<bool> {
    Ok(receipt(home, id, wake, run)?.0.is_some())
}

pub(super) fn receipt(
    home: &Path,
    id: &str,
    wake: &str,
    run: &Value,
) -> Result<(Option<Value>, bool)> {
    let history = ConversationStore::new(home).fold_committed(
        id,
        || (None, None::<Value>, false),
        |(reply, prior, turn), row, _| {
            let received = row["meta"]["matterWakeEventIds"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|v| v == wake));
            if row["kind"] == "agent_reply" {
                *prior = candidate_review::real_reply(
                    &row,
                    run["resultAt"]
                        .as_str()
                        .or_else(|| run["resultRevision"].as_str())
                        .unwrap_or_default(),
                )
                .then_some(row);
                if received && prior.is_some() {
                    *reply = prior.clone();
                }
            } else if received && row["kind"] == "agent_turn" {
                *turn = true;
                if prior
                    .as_ref()
                    .is_some_and(|p| p["turnId"].is_string() && p["turnId"] == row["turnId"])
                {
                    *reply = prior.take();
                }
            }
            Ok(())
        },
    );
    match history {
        Ok(((reply, _, turn), _)) => Ok((reply, turn)),
        Err(peer_store::StoreError::NotFound) => Ok((None, false)),
        Err(_) => Err(MatterStoreError::Unavailable.into()),
    }
}

fn retryable(
    read: &MatterRead<'_>,
    doc: &Value,
    run: &Value,
    home: &Path,
    card: Option<&str>,
) -> Result<Option<Value>> {
    Ok(projection(read, doc, run, home, card, true)?.filter(|v| v["kind"] == "exhausted"))
}

pub(super) fn projection(
    read: &MatterRead<'_>,
    doc: &Value,
    run: &Value,
    home: &Path,
    card: Option<&str>,
    read_reply: bool,
) -> Result<Option<Value>> {
    let id = matter_id(doc)?;
    let (Some(session), Some(epoch), Some(revision)) = (
        run["sessionId"].as_str(),
        run["followUpEpoch"].as_u64(),
        run["resultRevision"].as_str(),
    ) else {
        return Ok(None);
    };
    if !activity::protected_history(doc)
        || require_active(doc).is_err()
        || doc["activeRunId"].as_str().is_some_and(|s| s != session)
        || run["state"] != "settled"
        || !matches!(
            run["hostStatus"].as_str(),
            Some("verification_failed" | "result_ready")
        )
        || !run["acceptance"].is_null()
        || run["briefRevision"] != doc["briefRevision"]
        || revision.is_empty()
        || doc["reopenedAt"]
            .as_str()
            .is_some_and(|at| run["startedAt"].as_str().is_none_or(|start| start <= at))
    {
        return Ok(None);
    }
    let Some((activity, state, payload)) = read.candidate_wake(id, session, epoch, revision)?
    else {
        return Ok(None);
    };
    let retry = &payload["wakeRetry"];
    if payload["wakeKind"] != "session_ended" {
        return Ok(None);
    }
    let wake = format!("matter-wake-{activity}");
    let manual = retry["manualRetryCount"].as_u64().unwrap_or_default();
    let mut result = json!({
        "outboxId":read.terminal_wake_id(id,&activity)?, "sessionId":session,
        "followUpEpoch":epoch, "resultRevision":revision, "manualRetries":manual
    });
    let (reply, turn) = if read_reply {
        receipt(home, id, &wake, run)?
    } else {
        (None, false)
    };
    if let Some(reply) = reply {
        result["kind"] = json!("completed");
        result["summary"] = json!(candidate_review::safe_excerpt(
            reply["content"].as_str().unwrap_or_default()
        ));
        result["replyMessageId"] = reply["id"].clone();
        result["completedAt"] = reply["createdAt"].clone();
        return Ok(Some(result));
    }
    if same_candidate(doc, run)
        && matches!(
            doc["candidateReview"]["phase"].as_str(),
            Some("revision_requested" | "awaiting_confirmation" | "accepted")
        )
    {
        return Ok(None);
    }
    if state == "pending" {
        if retry["lastError"].is_string() {
            result["lastErrorCode"] = retry["lastError"].clone();
        }
        result["kind"] = json!(if let Some(start) =
            candidate_review::active_started_at(home, id, &wake)
        {
            result["startedAt"] = json!(start);
            "running"
        } else {
            "queued"
        });
        result["nextAttemptAt"] = retry["nextAttemptMs"].clone();
        result["attempts"] = json!(retry["attempts"].as_u64().unwrap_or_default());
        return Ok(Some(result));
    }
    let swallowed = state == "settled"
        && manual >= 1
        && retry["attempts"] == 0
        && retry["status"] == "pending"
        && doc["activeRunId"] == session
        && same_candidate(doc, run)
        && doc["candidateReview"]["phase"] == "review_failed"
        && !turn;
    if !(swallowed || state == "unknown" && retry["exhausted"] == true) {
        return Ok(None);
    }
    if let Some(turn) = card {
        let history = ConversationStore::new(home).fold_committed(
            id,
            || false,
            |matched, row, _| {
                if row["turnId"] == turn && row["kind"] == "system_card" {
                    *matched = retry["history"].as_array().map_or_else(
                        || {
                            row["turnKind"] == "wake"
                                && row["card"] == "agent_unavailable"
                                && matches!(
                                    retry["lastError"].as_str(),
                                    Some("model_timeout" | "model_transport_failed")
                                )
                                && row["content"].as_str().is_some_and(|text| {
                                    text.contains(retry["lastError"].as_str().unwrap_or_default())
                                })
                                && row["createdAt"]
                                    .as_str()
                                    .and_then(crate::parse_iso_ms)
                                    .is_some_and(|at| {
                                        run["endedAt"]
                                            .as_str()
                                            .and_then(crate::parse_iso_ms)
                                            .is_some_and(|end| at >= end)
                                            && retry["lastAttemptMs"]
                                                .as_i64()
                                                .is_some_and(|last| at <= last)
                                    })
                        },
                        |h| h.iter().any(|v| v["turnId"] == turn),
                    );
                }
                Ok(())
            },
        );
        match history {
            Ok((true, _)) => {}
            Ok(_) | Err(peer_store::StoreError::NotFound) => return Ok(None),
            Err(_) => return Err(MatterStoreError::Unavailable.into()),
        }
    }
    result["kind"] = json!("exhausted");
    result["canRetry"] = json!(true);
    result["lastAttemptAt"] = retry["lastAttemptMs"].clone();
    result["attempts"] = retry["attempts"].clone();
    result["lastErrorCode"] = retry["lastError"].clone();
    Ok(Some(result))
}

impl MatterService {
    pub(super) fn project_finalization(
        &self,
        read: &MatterRead<'_>,
        doc: &Value,
        run: &mut Value,
    ) -> Result<()> {
        if !activity::protected_history(doc) {
            return Ok(());
        }
        if let Some(wake) = projection(read, doc, run, &self.home, None, true)? {
            if wake["kind"] == "exhausted" {
                let mut legacy = wake.clone();
                legacy.as_object_mut().ok_or_else(invalid)?.remove("kind");
                run["exhaustedWake"] = legacy;
            }
            run["finalizationState"] = wake;
        } else if is_doc_active(doc)
            && let Some(mut prior) = read.replaced_retry(matter_id(doc)?)?
            && (prior["sessionId"] != run["sessionId"]
                || prior["followUpEpoch"] != run["followUpEpoch"]
                || (run["resultRevision"].is_string()
                    && prior["resultRevision"] != run["resultRevision"]))
            && !has_reply(
                &self.home,
                matter_id(doc)?,
                prior["eventId"].as_str().ok_or_else(invalid)?,
                &prior,
            )?
        {
            prior.as_object_mut().ok_or_else(invalid)?.remove("eventId");
            prior["kind"] = json!("superseded");
            prior["bySessionId"] = run["sessionId"].clone();
            prior["latestHostStatus"] = run["hostStatus"].clone();
            prior["latestFailureCode"] = run["failureCode"].clone();
            run["finalizationState"] = prior;
        }
        if let Some(row) = read
            .latest_matter_artifacts(matter_id(doc)?)?
            .into_iter()
            .filter(|r| r.kind == "report" && run["sessionId"] == r.run_id && r.bytes > 0)
            .max_by_key(|r| r.version)
        {
            run["reportPath"] = json!(row.relative_path);
        } else if (run["verificationV2"]["delivery_validity"] == "valid"
            || run["deliveryValidity"] == "valid")
            && let Some(session) = run["sessionId"].as_str()
        {
            let path = format!("runs/{session}/report.md");
            if peer_store::MatterFiles::new(&self.home)
                .read_artifact_slice(matter_id(doc)?, &path, 0, 1)
                .is_ok_and(|file| file.total_bytes > 0)
            {
                run["reportPath"] = json!(path);
            }
        }
        Ok(())
    }
    pub(crate) fn pending_input_conflict(&self, scope: &str, id: &str) -> Result<MatterCommit> {
        self.read(scope, |read| {
            let doc = read.ok_or(MatterStoreError::NotFound)?.get(id)?;
            Ok(MatterCommit {
                receipt: json!({
                    "ok":true, "version":1, "matterId":id, "revision":doc["revision"],
                    "claimed":false, "conflict":"pending_thread_input"
                }),
                replay: true,
            })
        })
    }
    pub fn retry_finalization(
        &self,
        scope: &str,
        id: &str,
        request: &Value,
    ) -> Result<MatterCommit> {
        validate_key(id)?;
        self.store.write(scope, |tx| -> Result<MatterCommit> {
            let mut doc = tx.get(id)?;
            let mut claimed = false;
            if let Some(run) = tx.runs(id, 0, 1, false)?.first()
                && let Some(wake) = retryable(tx, &doc, run, &self.home, None)?
                && [
                    "sessionId",
                    "followUpEpoch",
                    "resultRevision",
                    "outboxId",
                    "manualRetries",
                ]
                .iter()
                .all(|key| request[*key] == wake[*key])
            {
                claimed = tx.retry_terminal_wake(
                    id,
                    wake["outboxId"].as_i64().ok_or_else(invalid)?,
                    wake["manualRetries"].as_u64().ok_or_else(invalid)?,
                    crate::parse_iso_ms(&now()).ok_or_else(invalid)?,
                )?;
                if claimed
                    && same_candidate(&doc, run)
                    && doc["candidateReview"]["phase"] == "review_failed"
                {
                    let versions = current_versions(&doc);
                    let prior = doc["candidateReview"].take();
                    tx.archive_failed_review(
                        id,
                        wake["outboxId"].as_i64().ok_or_else(invalid)?,
                        &prior,
                    )?;
                    bump(&mut doc, false);
                    tx.replace(id, versions, &doc)?;
                }
            }
            Ok(MatterCommit {
                receipt: json!({
                    "ok": true, "version": 1, "matterId": id,
                    "revision": doc["revision"], "claimed": claimed,
                }),
                replay: !claimed,
            })
        })
    }

    pub(crate) fn failed_card(&self, scope: &str, turn: &str) -> Result<Option<(String, Value)>> {
        self.read(scope, |read| {
            if let Some(read) = read {
                for id in read.exhausted_threads()? {
                    if let Some(run) = read.runs(&id, 0, 1, false)?.first()
                        && let Some(wake) =
                            retryable(read, &read.get(&id)?, run, &self.home, Some(turn))?
                    {
                        return Ok(Some((id, wake)));
                    }
                }
            }
            Ok(None)
        })
    }
}

/// Only link a committed reply from the current terminal wake. The activity
/// itself is a reference and cannot assert that verification succeeded.
pub(crate) fn verification_reply(home: &Path, read: &MatterRead<'_>, doc: &Value) -> Option<Value> {
    let id = matter_id(doc).ok()?;
    let run = read.runs(id, 0, 1, false).ok()?.into_iter().next()?;
    if run["hostStatus"] != "verification_failed" {
        return None;
    }
    let (_, _, wake) = read
        .candidate_wake(
            id,
            run["sessionId"].as_str()?,
            run["followUpEpoch"].as_u64()?,
            run["resultRevision"].as_str()?,
        )
        .ok()??;
    let notice = &wake["verificationNotice"];
    let source = notice["originConversationId"]
        .as_str()
        .or_else(|| wake["originConversationId"].as_str())?;
    let route = MatterService::verification_route(home, doc["workspaceId"].as_str()?, id, source)
        .ok()??;
    let mut result = projection(read, doc, &run, home, None, true).ok()??;
    if result["kind"] != "completed" {
        return None;
    }
    if notice["state"] == "sent"
        && route
            .iter()
            .any(|key| notice["targetConversationId"] == *key)
    {
        result["verificationReceiptId"] = wake["verificationNotice"]["cardId"].clone();
    }
    Some(result)
}
