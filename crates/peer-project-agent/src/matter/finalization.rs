//! Recovery operates on the original notification, never on a worker operation.
use super::*;
use peer_store::ConversationStore;

fn retryable(
    read: &MatterRead<'_>,
    doc: &Value,
    run: &Value,
    home: &Path,
    card: Option<&str>,
) -> Result<Option<Value>> {
    let id = matter_id(doc)?;
    let (Some(session), Some(epoch), Some(revision)) = (
        run["sessionId"].as_str(),
        run["followUpEpoch"].as_u64(),
        run["resultRevision"].as_str(),
    ) else {
        return Ok(None);
    };
    if require_active(doc).is_err()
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
        || (doc["candidateReview"]["candidate"]["resultRevision"] == revision
            && matches!(
                doc["candidateReview"]["phase"].as_str(),
                Some("revision_requested" | "awaiting_confirmation")
            ))
    {
        return Ok(None);
    }
    let Some((activity, state, payload)) = read.candidate_wake(id, session, epoch, revision)?
    else {
        return Ok(None);
    };
    let retry = &payload["wakeRetry"];
    if state != "unknown" || retry["exhausted"] != true || payload["wakeKind"] != "session_ended" {
        return Ok(None);
    }
    let wake = format!("matter-wake-{activity}");
    let history = ConversationStore::new(home).fold_committed(
        id,
        || (false, None::<String>, false),
        |(answered, prior, matched), row, _| {
            let received = row["meta"]["matterWakeEventIds"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|v| v == &wake));
            if row["kind"] == "agent_reply" && row["role"] == "assistant" && row["fallback"] != true
            {
                *prior = row["turnId"].as_str().map(str::to_owned);
                *answered |= received;
            }
            if received
                && row["kind"] == "agent_turn"
                && prior.as_ref().is_some_and(|turn| row["turnId"] == *turn)
            {
                *answered = true;
            }
            if let Some(turn) = card
                && row["turnId"] == turn
                && row["kind"] == "system_card"
            {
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
        Ok(((answered, _, matched), _)) if answered || (card.is_some() && !matched) => {
            return Ok(None);
        }
        Err(peer_store::StoreError::NotFound) if card.is_some() => return Ok(None),
        Err(peer_store::StoreError::NotFound) | Ok(_) => {}
        Err(_) => return Err(MatterStoreError::Unavailable.into()),
    }
    Ok(Some(json!({
        "outboxId":read.terminal_wake_id(id,&activity)?,
        "sessionId":session, "followUpEpoch":epoch, "resultRevision":revision,
        "manualRetries":retry["manualRetryCount"].as_u64().unwrap_or_default(),
        "attempts":retry["attempts"], "lastErrorCode":retry["lastError"],
        "lastAttemptAt":retry["lastAttemptMs"], "canRetry":true,
    })))
}

impl MatterService {
    pub(super) fn project_finalization(
        &self,
        read: &MatterRead<'_>,
        doc: &Value,
        run: &mut Value,
    ) -> Result<()> {
        if let Some(wake) = retryable(read, doc, run, &self.home, None)? {
            run["exhaustedWake"] = wake;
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
    pub fn retry_finalization(
        &self,
        scope: &str,
        id: &str,
        request: &Value,
    ) -> Result<MatterCommit> {
        validate_key(id)?;
        self.store.write(scope, |tx| -> Result<MatterCommit> {
            let doc = tx.get(id)?;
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
