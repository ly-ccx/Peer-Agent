//! Validate and project one admitted tool observation.
use crate::{StoreError, durable_jsonl as log};
use peer_protocol::{collect_tool_result_evidence_refs, javascript_trim};
use serde_json::{Value, json};
use std::{path::Path, sync::atomic::AtomicBool};

/// Host-owned execution report, never accepted from a renderer/model endpoint.
/// Deliberately not Deserialize. Tool output and assistant prose are not reports.
pub struct HostToolEvidence<'a> {
    pub conversation_id: &'a str,
    pub plan_id: Option<&'a str>,
    pub stream_id: Option<&'a str>,
    pub tool_name: &'a str,
    pub capability_id: &'a str,
    pub tool_call_id: &'a str,
    pub grant: &'a Value,
    pub result: &'a Value,
}

pub(crate) fn text(v: &str, max: usize) -> bool {
    !javascript_trim(v).is_empty() && v.len() <= max
}
pub(crate) fn validate_report(report: &HostToolEvidence<'_>) -> Result<(), StoreError> {
    let bad = StoreError::EvidenceInvalid;
    let result = report.result;
    let grant = report.grant;
    if !text(report.conversation_id, 200)
        || !text(report.tool_name, 200)
        || !text(report.capability_id, 200)
        || !text(report.tool_call_id, 200)
        || report.plan_id.is_some_and(|s| !text(s, 200))
        || report.stream_id.is_some_and(|s| !text(s, 200))
        || result["toolCallId"].as_str() != Some(report.tool_call_id)
        || grant["toolCallId"].as_str() != Some(report.tool_call_id)
        || !grant["grantId"].as_str().is_some_and(|s| text(s, 200))
        || !grant["granted"].is_boolean()
        || grant
            .get("capabilityId")
            .is_some_and(|id| id != report.capability_id)
        || result
            .get("capabilityId")
            .is_some_and(|id| id != report.capability_id)
        || result["evidence"]
            .get("permissionGrantId")
            .is_some_and(|id| id != &grant["grantId"])
        || !result["outputPreview"].is_object()
        || !["success", "failed", "denied", "cancelled"]
            .contains(&result["status"].as_str().unwrap_or(""))
        || result["status"] == "success" && grant["granted"] != true
        || result["evidence"]["toolCallId"].as_str() != Some(report.tool_call_id)
        || !result["evidence"]["evidenceId"]
            .as_str()
            .is_some_and(|s| text(s, 200))
        || !result["evidence"]["summary"].is_string()
        || !result["evidence"]["artifactRefs"].is_array()
        || result["evidence"].get("retiredDispatchId").is_some()
            && peer_protocol::retired_tool_dispatch(result).is_none()
    {
        return Err(bad);
    }
    for at in [&result["completedAt"], &grant["decidedAt"]] {
        if !at.as_str().is_some_and(|s| {
            s.len() <= 64
                && time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
                    .is_ok()
        }) {
            return Err(bad);
        }
    }
    if !["once", "task", "session", "scope", "persistent", "denied"]
        .contains(&grant["duration"].as_str().unwrap_or(""))
        || grant["granted"] == false && grant["duration"] != "denied"
        || grant["granted"] == true && grant["duration"] == "denied"
    {
        return Err(bad);
    }
    Ok(())
}

impl HostToolEvidence<'_> {
    /// Project a validated host observation without performing any write.
    pub fn project(
        &self,
        home: &Path,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        let report = self;
        let mut rows = Vec::new();
        log::check_cancel(cancel)?;
        validate_report(report)?;
        let refs = collect_tool_result_evidence_refs(Some(report.tool_call_id), report.result)
            .map_err(|_| StoreError::HistoryLimit)?;
        if report.result["evidence"]["artifactRefs"]
            .as_array()
            .unwrap()
            .len()
            > 1024
        {
            return Err(StoreError::HistoryLimit);
        }
        let artifacts: Vec<_> = report.result["evidence"]["artifactRefs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                v.as_str()
                    .map(javascript_trim)
                    .filter(|s| text(s, 8192))
                    .ok_or(StoreError::EvidenceInvalid)
            })
            .collect::<Result<_, _>>()?;
        let mut goal_refs = refs
            .iter()
            .filter(|r| r.starts_with("local-web-ui-artifact://"));
        let verified = match (report.capability_id, goal_refs.next()) {
            ("local.browser.observe", Some(artifact)) => {
                if goal_refs.next().is_some()
                    || !artifacts.contains(&artifact.as_str())
                    || !matches!(report.tool_name, "browser_observe" | "browser_screenshot")
                    || report.result["status"] != "success"
                {
                    return Err(StoreError::EvidenceInvalid);
                }
                let pair = crate::PolicyStore::new(home)
                    .verified_goal_image(
                        report.conversation_id,
                        report.tool_call_id,
                        report.grant["grantId"]
                            .as_str()
                            .ok_or(StoreError::EvidenceInvalid)?,
                        artifact,
                    )
                    .map_err(|_| StoreError::EvidenceInvalid)?;
                let expected = report.result["evidence"]
                    .get("visualEpoch")
                    .unwrap_or(&report.result["output"]);
                if report.plan_id.is_some_and(|id| id != pair.1.plan_id)
                    || expected["goalPlanId"] != pair.1.plan_id
                    || expected["documentEpoch"] != pair.1.document_epoch
                    || expected["goalTargetGeneration"] != pair.1.target_generation
                    || expected["goalArtifactRef"] != *artifact
                {
                    return Err(StoreError::EvidenceInvalid);
                }
                Some(pair)
            }
            (_, Some(_)) => return Err(StoreError::EvidenceInvalid),
            (_, None) => None,
        };
        let plan_id = verified
            .as_ref()
            .map(|(_, receipt)| receipt.plan_id.as_str())
            .or(report.plan_id);
        for evidence_ref in refs {
            let mut row = json!({"evidenceRef":evidence_ref,"createdAt":report.result["completedAt"],"conversationId":report.conversation_id,"toolCallId":report.tool_call_id,"capabilityId":report.capability_id,"toolName":report.tool_name});
            if let Some(plan) = plan_id {
                row["planId"] = json!(plan)
            }
            if let Some(stream) = report.stream_id {
                row["streamId"] = json!(stream)
            }
            if !artifacts.is_empty() {
                row["artifactRefs"] = json!(artifacts)
            }
            row["status"] = report.result["status"].clone();
            if let Some((_, receipt)) = &verified {
                row["documentEpoch"] = json!(receipt.document_epoch);
                row["targetGeneration"] = json!(receipt.target_generation);
            }
            if let Some(outcome) = report.result["evidence"].get("dispatchOutcome") {
                row["dispatchOutcome"] = outcome.clone();
            }
            if let Some(artifacts) = report.result["evidence"].get("userArtifacts") {
                row["userArtifacts"] = artifacts.clone();
            }
            if let Some(exit_code) = report.result["evidence"]
                .get("exitCode")
                .or_else(|| report.result["output"].get("exitCode"))
                .and_then(Value::as_i64)
                .and_then(|code| i32::try_from(code).ok())
            {
                row["exitCode"] = json!(exit_code);
            }
            if let Some(ext_call_id) = report.result["evidence"]
                .get("externalToolCallId")
                .or_else(|| report.result["output"].get("externalToolCallId"))
                .and_then(Value::as_str)
                .filter(|id| text(id, 200))
            {
                row["externalToolCallId"] = json!(ext_call_id);
            }
            if let Some(summary) = report.result["evidence"]
                .get("summary")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let redacted = crate::memory_markdown::redact_credential_text(summary);
                let mut end = redacted.len().min(512);
                while end > 0 && !redacted.is_char_boundary(end) {
                    end -= 1;
                }
                if end > 0 {
                    row["summary"] = json!(&redacted[..end]);
                }
            }
            if let Some(preview) = report.result["evidence"].get("bodyPreview")
                && report.result["status"] == "success"
                && matches!(
                    (report.capability_id, preview["kind"].as_str()),
                    ("local.file.read" | "local.git.query", Some("file"))
                        | ("local.shell.exec", Some("command"))
                )
                && preview["text"]
                    .as_str()
                    .is_some_and(|text| text.len() <= 16_000)
            {
                row["bodyPreview"] = preview.clone();
            }
            rows.push(row);
        }
        Ok(rows)
    }
}
