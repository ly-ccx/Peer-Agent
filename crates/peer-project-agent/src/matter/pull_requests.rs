//! Explicit PR associations from an already authorized first-party HTTP observation.
use super::*;
use crate::SessionSupervisor;
use peer_protocol::project_matter::MatterPullRequestLink;
use peer_store::{ConversationStore, ToolArtifactRef, ToolArtifactStore, ToolProvenance};

fn unavailable() -> MatterError {
    MatterError::Rejected("PULL_REQUEST_SOURCE_UNAVAILABLE")
}

impl MatterService {
    pub(super) fn link_pull_request(
        &self,
        supervisor: &SessionSupervisor,
        op: &Operation<'_>,
        id: &str,
        versions: MatterVersions,
        link: &MatterPullRequestLink,
    ) -> Result<MatterCommit> {
        if versions.brief_revision.is_none() {
            return Err(invalid());
        }
        let _transition = supervisor.transition_lock_for_matter()?;
        self.mutate(op, &json!(["link_pr",id,versions.revision,versions.brief_revision,link]), |tx| {
            let mut doc = checked(tx, id, versions)?;
            require_active(&doc)?;
            if doc["review"]["reviewId"] != link.review_id {
                return Err(unavailable());
            }
            let (candidate, _) = self.complete_review(supervisor, tx, &doc, None)?;
            let binding = &candidate.plan.as_ref().ok_or_else(unavailable)?["deliveryBinding"];
            if candidate.version["git"]["clean"] != true {
                return Err(unavailable());
            }
            let indexed = self.direct_rows(&doc, std::slice::from_ref(&link.evidence_ref))?
                .into_iter().next().ok_or_else(unavailable)?;
            let output = self.pull_request_output(id, &indexed).ok_or_else(unavailable)?;
            let head = candidate.version["git"]["commit"].as_str().ok_or_else(unavailable)?;
            let base = candidate.version["git"]["baseSha"].as_str().ok_or_else(unavailable)?;
            let mut source = verified_source(&self.home, id, &output, head, base).ok_or_else(unavailable)?;
            let repo = source["repository"].as_str().ok_or_else(unavailable)?;
            if !crate::worktree::matter_github_repository(binding, repo) {
                return Err(unavailable());
            }
            source["evidenceRef"] = json!(link.evidence_ref);
            source["reviewId"] = json!(link.review_id);
            let run = &candidate.run;
            let label = format!("PR #{}", source["number"]);
            let run_ref = json!({"matterId":id,"sessionId":run["sessionId"],"followUpEpoch":run["followUpEpoch"]});
            let item = deliverables::resource("pr", &label, source, &run["resultRevision"], &run_ref, "available", None);
            let mut prior = doc["pullRequestLinks"].as_array().cloned().unwrap_or_default();
            if prior.iter().any(|link| link["deliverableId"] == item["deliverableId"]) {
                return Err(MatterError::Rejected("DELIVERABLE_ALREADY_LINKED"));
            }
            if prior.len() >= 20 {
                return Err(MatterError::Rejected("DELIVERABLE_LIMIT"));
            }
            let activity = op.record(tx, &doc, "deliverable_linked", &label, item.clone())?;
            let mut item = item;
            item["linkedActivityId"] = json!(activity.activity_id);
            prior.push(item);
            doc["pullRequestLinks"] = json!(prior);
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            Ok(receipt(&doc, &activity))
        })
    }

    pub(super) fn pull_request_deliverables(&self, doc: &Value, runs: &[Value]) -> Vec<Value> {
        doc["pullRequestLinks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|record| record["sourceRef"]["reviewId"] == doc["review"]["reviewId"])
            .map(|record| {
                let reference = &record["runRef"];
                let binding = runs
                    .iter()
                    .find(|run| {
                        run["sessionId"] == reference["sessionId"]
                            && run["followUpEpoch"] == reference["followUpEpoch"]
                    })
                    .map(|run| &run["deliveryBinding"]);
                self.revalidate_pull_request(record, binding)
            })
            .collect()
    }

    pub(super) fn revalidate_pull_request(&self, record: &Value, binding: Option<&Value>) -> Value {
        let source = &record["sourceRef"];
        let check = || {
            let id = record["runRef"]["matterId"].as_str()?;
            let reference = source["evidenceRef"].as_str()?;
            let row = ToolProvenance::new(&self.home)
                .list_for_conversation(id, None)
                .ok()?
                .into_iter()
                .find(|row| row["evidenceRef"] == reference)?;
            let output = self.pull_request_output(id, &row)?;
            let mut current = verified_source(
                &self.home,
                id,
                &output,
                source["headSha"].as_str()?,
                source["baseSha"].as_str()?,
            )?;
            current["evidenceRef"] = source["evidenceRef"].clone();
            current["reviewId"] = source["reviewId"].clone();
            (current == *source
                && crate::worktree::matter_github_repository(
                    binding?,
                    source["repository"].as_str()?,
                ))
            .then_some(())
        };
        let mut record = record.clone();
        if check().is_none() {
            record["validity"] = json!("unavailable");
            record["reasonCode"] = json!("PULL_REQUEST_SOURCE_UNAVAILABLE");
        }
        record
    }

    fn pull_request_output(&self, id: &str, row: &Value) -> Option<Value> {
        if row["conversationId"] != id
            || row["capabilityId"] != "local.web.fetch"
            || !row["planId"].is_null()
        {
            return None;
        }
        let call = row["toolCallId"].as_str()?;
        let stream = row["streamId"].as_str()?;
        let store = ConversationStore::new(&self.home);
        let (output, _) = store
            .fold_committed(
                id,
                || None,
                |output, message, _| {
                    if message["kind"] != "direct_tool_step"
                        || message["turnId"] != stream
                        || message["streamId"] != stream
                        || review::positive_result_ref(row, &message).is_none()
                    {
                        return Ok(());
                    }
                    if let Some(segment) = message["segments"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|segment| segment["toolCallId"] == call)
                    {
                        *output = Some(segment["result"]["output"].clone());
                    }
                    Ok(())
                },
            )
            .ok()?;
        output
    }
}

fn verified_source(
    home: &Path,
    conversation: &str,
    output: &Value,
    head: &str,
    base: &str,
) -> Option<Value> {
    if output["httpStatus"] != 200
        || output["contentTruncated"] != false
        || output["fetchMode"] != "http"
        || !output["contentType"]
            .as_str()?
            .starts_with("application/json")
        || output["requestedUrl"] != output["finalUrl"]
    {
        return None;
    }
    let target = output["finalUrl"]
        .as_str()?
        .strip_prefix("https://api.github.com/repos/")?;
    let (repo, number) = target.split_once("/pulls/")?;
    let (owner, name) = repo.split_once('/')?;
    if [owner, name].iter().any(|part| {
        part.is_empty()
            || part.len() > 100
            || !part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    }) {
        return None;
    }
    let id: u64 = number.parse().ok()?;
    if id == 0 || id.to_string() != number {
        return None;
    }
    let reference: ToolArtifactRef =
        serde_json::from_value(output["nativeContentRef"].clone()).ok()?;
    if reference.bytes > 128 * 1024 {
        return None;
    }
    let bytes = ToolArtifactStore::new(home)
        .read_window(
            conversation,
            &reference,
            0,
            reference.bytes as usize,
            &|| false,
        )
        .ok()?
        .bytes;
    let body: Value = serde_json::from_slice(&bytes).ok()?;
    let url = format!("https://github.com/{repo}/pull/{id}");
    if body["html_url"] != url
        || body["number"] != id
        || body["head"]["sha"] != head
        || body["base"]["sha"] != base
        || !body["base"]["repo"]["full_name"]
            .as_str()?
            .eq_ignore_ascii_case(repo)
    {
        return None;
    }
    Some(json!({
        "number":id,"repository":repo,"url":url,"headSha":head,"baseSha":base,
        "observedState":body["state"],"artifactSha256":reference.sha256,
    }))
}
