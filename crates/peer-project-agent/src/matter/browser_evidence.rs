//! Open a host-owned browser observation only in its original conversation and run.
use super::{MatterService, positive_result_ref};
use crate::supervisor::SessionSupervisor;
use peer_protocol::browser::BrowserCapability;
use peer_store::{
    ConversationStore, PolicyStore, ToolArtifactStore,
    browser_image::{ImageAccess, SensitivityClass},
};
use serde_json::{Value, json};

impl MatterService {
    pub fn is_browser_evidence(row: &Value) -> bool {
        row["capabilityId"]
            .as_str()
            .and_then(BrowserCapability::from_id)
            .is_some()
    }

    /// The context selects a candidate. Authority comes from the Bot policy, original
    /// committed message, capture receipt, and, for a worker, the supervisor's run.
    pub fn open_browser_evidence(&self, row: &Value, context: &Value) -> Option<Value> {
        let home = &self.home;
        let ws = context["workspaceId"].as_str()?;
        let turn = row["streamId"].as_str()?;
        let call = row["toolCallId"].as_str()?;
        let conversation = row["conversationId"].as_str()?;
        let cap = BrowserCapability::from_id(row["capabilityId"].as_str()?)?;
        if !matches!(
            cap,
            BrowserCapability::Observe | BrowserCapability::Transfer
        ) || row["toolName"] != cap.names().0
            || row["evidenceRef"] != format!("tool-result://{call}")
        {
            return None;
        }
        let policy = PolicyStore::new(home);
        let owner = policy.read_existing(ws).ok()?;
        let history = ConversationStore::new(home);
        let meta = history.read_metadata(conversation).ok()?.metadata?;
        let bot = history
            .read_metadata(&owner.conversation_id)
            .ok()?
            .metadata?;
        if bot["role"] != "project_agent" || bot["workspaceId"] != ws || meta["workspaceId"] != ws {
            return None;
        }
        let mut identity = json!({"workspaceId":ws,"ownerBotId":owner.workspace_id,
        "conversationId":conversation,"turnId":turn});
        if let Some(task) = context.get("task") {
            let session = task["sessionId"].as_str()?;
            let plan_id = task["planId"].as_str()?;
            let plan = SessionSupervisor::new(home, None).find_plan_by_session(ws, session)?;
            let origin = &plan["delegationOrigin"];
            if plan["planId"] != plan_id
                || origin["workspaceId"] != ws
                || origin["sessionId"] != session
                || origin["workerConversationId"] != conversation
                || (!row["planId"].is_null() && row["planId"] != plan_id)
                || origin["matterId"] != context["matterId"]
                || origin["followUpEpoch"].as_u64().unwrap_or_default()
                    != task["followUpEpoch"].as_u64()?
            {
                return None;
            }
            identity["sessionId"] = json!(session);
            identity["planId"] = json!(plan_id);
            identity["followUpEpoch"] = task["followUpEpoch"].clone();
            identity["matterId"] = origin["matterId"].clone();
        } else {
            if !row["planId"].is_null() || context["turnId"] != turn {
                return None;
            }
            match meta["role"].as_str()? {
                "matter_thread"
                    if meta["parentConversationId"] == owner.conversation_id
                        && context["matterId"] == conversation =>
                {
                    identity["matterId"] = json!(conversation);
                }
                "project_agent"
                    if owner.conversation_id == conversation && context["matterId"].is_null() => {}
                _ => return None,
            }
        }
        // Finish the potentially long conversation scan before acquiring the Vault write gate.
        let task = context.get("task");
        let epoch = task
            .and_then(|t| t["followUpEpoch"].as_u64())
            .unwrap_or_default();
        let marker = task
            .and_then(|t| t["sessionId"].as_str())
            .map(|session| format!("worker-followup-{session}-{epoch}"));
        let ((count, grant_id, _), _) = history
            .fold_committed(
                conversation,
                || (0usize, None, epoch == 0),
                |(count, id, in_epoch), msg, _| {
                    if marker.is_some() && msg["kind"] == "user_followup" {
                        *in_epoch = msg["id"].as_str() == marker.as_deref()
                            && msg["followUpEpoch"] == epoch;
                    }
                    if *in_epoch
                        && msg["role"] == "assistant"
                        && msg["streamId"] == turn
                        && positive_result_ref(row, &msg).is_some()
                    {
                        *count += 1;
                        *id = msg["permissionGrants"]
                            .as_array()
                            .and_then(|list| {
                                list.iter()
                                    .find(|g| g["toolCallId"] == call && g["granted"] == true)
                            })
                            .and_then(|g| g["grantId"].as_str())
                            .map(str::to_owned);
                    }
                    Ok(())
                },
            )
            .ok()?;
        if count != 1 {
            return None;
        }
        let gate = policy.browser_image_gate(ws).ok()?;
        if cap == BrowserCapability::Transfer {
            let transfer = ToolArtifactStore::new(home)
                .check_transfer_header(&gate, ws, conversation, call)
                .ok()?;
            if transfer.stream_id != turn || grant_id.as_ref() != Some(&transfer.binding.grant_id) {
                return None;
            }
            return Some(
                json!({"version":1,"identity":identity,"toolCallId":call,"evidenceRef":row["evidenceRef"],
                "capturedAt":transfer.captured_at,"targetKind":transfer.binding.origin.target_kind,"documentEpoch":transfer.document_epoch,
                "sensitivityClass":"D3","rawSha256":transfer.source_sha256,"actualMime":transfer.actual_mime,"bytes":transfer.bytes}),
            );
        }
        let receipt = gate.observation(ws, conversation, call).ok()?;
        let bound = &receipt.observation;
        if receipt.stream_id != turn || grant_id.as_ref() != Some(&bound.grant_id) {
            return None;
        }
        let store = ToolArtifactStore::new(home);
        let mut capsule = json!({"version":1,"identity":identity,"toolCallId":call,
        "evidenceRef":row["evidenceRef"],"capturedAt":receipt.captured_at,
        "targetKind":bound.origin.target_kind,"documentEpoch":receipt.document_epoch,
        "sensitivityClass":"D2","observationSha256":bound.artifact.sha256});
        if let Some(image) = &receipt.image {
            let binding = gate.resolve(ws, conversation, call).ok()?;
            if binding.artifact != *image
                || binding.grant_id != bound.grant_id
                || binding.origin != bound.origin
            {
                return None;
            }
            let header = store
                .browser_image_header(
                    image,
                    &ImageAccess {
                        owner_bot_id: ws,
                        conversation_id: conversation,
                        tool_call_id: call,
                        grant_active: &|id| id == bound.grant_id,
                    },
                    &|| false,
                )
                .ok()?;
            if header.capture.document_epoch != receipt.document_epoch {
                return None;
            }
            capsule["sensitivityClass"] = json!(header.capture.sensitivity_class);
            capsule["rawSha256"] = json!(header.raw.sha256);
            capsule["modelSha256"] = json!(header.model.map(|m| m.sha256));
            if header.capture.sensitivity_class == SensitivityClass::D3 {
                return Some(capsule);
            }
        }
        capsule["origin"] =
            json!({"scheme":bound.origin.scheme,"host":bound.origin.host,"port":bound.origin.port});
        capsule["untrusted"] = json!(true);
        capsule["summary"] = json!(store.browser_observation_summary(&receipt, &gate).ok()?);
        Some(capsule)
    }
    pub(super) fn project_browser_row(&self, row: &mut Value, context: &Value) -> bool {
        if !Self::is_browser_evidence(row) {
            return true;
        }
        match self.open_browser_evidence(row, context) {
            Some(capsule) => {
                row["browserCapsule"] = capsule;
                true
            }
            None => false,
        }
    }
}
