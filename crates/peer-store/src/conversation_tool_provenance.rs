//! Read provenance from the committed Tool Call, Tool Result and Grant triplet.
//! The caller supplies a conversation already admitted by the host.
use crate::{ConversationStore, StoreError};
use serde_json::Value;
use std::collections::HashSet;

impl ConversationStore {
    /// Check successful tool and artifact references within one owned
    /// conversation. Assistant text, model output and unresolved dispatches
    /// cannot establish provenance.
    pub fn owns_tool_references(
        &self,
        conversation_id: &str,
        references: &[&str],
    ) -> Result<bool, StoreError> {
        if references.len() > 1024 || references.iter().any(|r| r.is_empty() || r.len() > 8192) {
            return Err(StoreError::EvidenceInvalid);
        }
        if references.is_empty() {
            return Ok(true);
        }
        let home = self.directory.parent().ok_or(StoreError::EvidenceInvalid)?;
        let rows = ToolProvenance::new(home).list_for_conversation(conversation_id, None)?;
        Ok(references.iter().all(|reference| {
            rows.iter()
                .any(|row| ToolProvenance::owns_reference(row, reference))
        }))
    }
}

/// Compatibility projection of host facts from explicitly admitted objects.
pub struct ToolProvenance {
    home: std::path::PathBuf,
}

impl ToolProvenance {
    /// Only a settled positive observation can be transferred as a reference.
    pub fn owns_reference(row: &Value, reference: &str) -> bool {
        row["status"] == "success"
            && row["dispatchOutcome"] != "not_dispatched"
            && (row["evidenceRef"] == reference
                || reference
                    .strip_prefix("evidence://")
                    .is_some_and(|key| row["evidenceRef"] == key)
                || row["userArtifacts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|artifact| artifact["ref"] == reference))
    }

    pub fn new(home: impl AsRef<std::path::Path>) -> Self {
        Self {
            home: home.as_ref().to_owned(),
        }
    }

    /// A bounded Plan read supplies the current acting conversations and any
    /// synthetic observations persisted by a host Plan transaction.
    pub fn list_for_plan(
        &self,
        plan_id: &str,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        let source = crate::GoalSourceStore::new(&self.home);
        let initial = source.read_raw_fields(plan_id, 16 * 1024 * 1024, cancel)?;
        let rows = self.list_for_plan_record(&initial.raw_plan, cancel)?;
        if source
            .read_raw_fields(plan_id, 16 * 1024 * 1024, cancel)?
            .source_revision
            != initial.source_revision
        {
            return Err(StoreError::VersionChanged);
        }
        Ok(rows)
    }

    /// `plan` must be a record read by the host or a host-owned pending Plan
    /// transaction. Model input is never a Plan record.
    pub fn list_for_plan_record(
        &self,
        plan: &Value,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        let id = plan["planId"].as_str().ok_or(StoreError::EvidenceInvalid)?;
        let owner = &plan["delegationOrigin"];
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        for conversation in [
            plan["conversationId"].as_str(),
            owner["workerConversationId"].as_str(),
            owner["verifierConversationId"].as_str(),
        ]
        .into_iter()
        .flatten()
        .filter(|conversation| seen.insert(*conversation))
        {
            match self.list_for_conversation(conversation, cancel) {
                Ok(observed) => rows.extend(
                    observed
                        .into_iter()
                        .filter(|row| row["planId"].as_str().is_none_or(|bound| bound == id)),
                ),
                Err(StoreError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        rows.extend(
            plan["criterionResults"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|criterion| &criterion["hostToolProvenance"])
                .chain(std::iter::once(
                    &plan["deliveryReview"]["hostToolProvenance"],
                ))
                .chain(std::iter::once(&plan["hostToolProvenance"]))
                .filter_map(Value::as_array)
                .flatten()
                .filter(|row| {
                    row["planId"] == id
                        && row["conversationId"]
                            .as_str()
                            .is_some_and(|conversation| seen.contains(conversation))
                })
                .cloned(),
        );
        Ok(rows)
    }

    pub fn find_for_conversation(
        &self,
        conversation: &str,
        refs: &[String],
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        if refs.is_empty() {
            return Ok(Vec::new());
        }
        if refs.len() > 1024
            || refs
                .iter()
                .any(|reference| reference.is_empty() || reference.len() > 8192)
        {
            return Err(StoreError::EvidenceInvalid);
        }
        let mut rows = self.list_for_conversation(conversation, cancel)?;
        let wanted: HashSet<_> = refs.iter().map(String::as_str).collect();
        rows.retain(|row| {
            row["evidenceRef"]
                .as_str()
                .is_some_and(|reference| wanted.contains(reference))
        });
        Ok(rows)
    }

    pub fn list_for_conversation(
        &self,
        conversation: &str,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        let store = ConversationStore::new(&self.home);
        let execution = store.read_conversation_execution(conversation)?;
        let (rows, source) = store.fold_committed(conversation, Vec::new, |rows, message, _| {
            crate::durable_jsonl::check_cancel(cancel)?;
            if message["role"] != "assistant" || message["pending"] == true {
                return Ok(());
            }
            for segment in message["segments"].as_array().into_iter().flatten() {
                let result = &segment["result"];
                let (Some(call), Some(tool), Some(capability)) = (
                    segment["toolCallId"].as_str(),
                    segment["tool"].as_str(),
                    result["capabilityId"].as_str(),
                ) else {
                    continue;
                };
                if segment["type"] != "tool-call"
                    || result["error"]["code"] == "execution_outcome_unknown"
                    || execution.as_ref().is_some_and(|run| {
                        run.pending_tools
                            .iter()
                            .any(|pending| pending.tool_call_id == call)
                    })
                {
                    continue;
                }
                let Some(grant) = message["permissionGrants"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|grant| {
                        grant["toolCallId"] == call
                            && result["evidence"]
                                .get("permissionGrantId")
                                .is_none_or(|id| id == &grant["grantId"])
                    })
                else {
                    continue;
                };
                let report = crate::HostToolEvidence {
                    conversation_id: conversation,
                    plan_id: result["evidence"]["hostPlanId"]
                        .as_str()
                        .or_else(|| message["nativeGoalPlanId"].as_str()),
                    stream_id: message["streamId"].as_str(),
                    tool_name: tool,
                    capability_id: capability,
                    tool_call_id: call,
                    grant,
                    result,
                };
                match report.project(&self.home, cancel) {
                    Ok(projected) => rows.extend(projected.into_iter().map(|mut row| {
                        if message["kind"] == "agent_activity"
                            && message["nativeVerifierId"].is_string()
                            && grant["granted"] == true
                            && grant["metadata"]["readonlyWorkerId"] == message["nativeVerifierId"]
                        {
                            row["nativeVerifierId"] = message["nativeVerifierId"].clone();
                        }
                        row
                    })),
                    Err(StoreError::EvidenceInvalid) => continue,
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        })?;
        source.check_index(&store.directory.join("index.jsonl"))?;
        if store.read_conversation_execution(conversation)? != execution {
            return Err(StoreError::VersionChanged);
        }
        Ok(rows)
    }
}
