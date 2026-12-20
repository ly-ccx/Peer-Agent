//! Recheck the immutable artifact-to-call binding at both preparation and physical send.
use super::{
    ModelError,
    wire::{self, Wire, WireInput},
};
use peer_store::{
    PolicyStore, ToolArtifactRef, ToolArtifactStore,
    browser_image::ImageAccess,
    vault_rules::browser::{BrowserImageGate, ImageGrantBinding},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const ADMISSION_CHANGED: &str = "browser_image_admission_changed";
pub(super) struct SendBinding {
    home: PathBuf,
    workspace: String,
    records: Vec<ImageGrantBinding>,
}
impl SendBinding {
    pub fn admit(&self) -> Result<BrowserImageGate, ModelError> {
        let changed = || ModelError::new(ADMISSION_CHANGED);
        let gate = PolicyStore::new(&self.home)
            .browser_image_gate(&self.workspace)
            .map_err(|_| changed())?;
        for record in &self.records {
            if gate
                .resolve(
                    &self.workspace,
                    &record.conversation_id,
                    &record.tool_call_id,
                )
                .ok()
                .as_ref()
                != Some(record)
            {
                return Err(changed());
            }
            let active = |id: &str| id == record.grant_id;
            ToolArtifactStore::new(&self.home)
                .read_browser_pixels(&record.artifact, &access(record, &active), &|| false)
                .map_err(|_| changed())?;
        }
        Ok(gate)
    }
}
fn access<'a>(record: &'a ImageGrantBinding, active: &'a dyn Fn(&str) -> bool) -> ImageAccess<'a> {
    ImageAccess {
        owner_bot_id: &record.workspace_id,
        conversation_id: &record.conversation_id,
        tool_call_id: &record.tool_call_id,
        grant_active: active,
    }
}
pub struct BrowserHistory<'a> {
    pub workspace: &'a str,
    pub text_only: bool,
}
pub(super) struct Source<'a> {
    pub home: &'a Path,
    pub conversation: &'a str,
    pub policy: BrowserHistory<'a>,
    pub history: &'a Value,
}
impl Source<'_> {
    pub fn encode(
        &self,
        wire: Wire,
        input: &WireInput<'_>,
        cancel: &impl Fn() -> bool,
    ) -> Result<(Value, Option<SendBinding>), ModelError> {
        let mut messages = input.messages.to_vec();
        let mut bound = Vec::new();
        let mut ids = std::collections::HashSet::new();
        let mut native_ids: std::collections::HashSet<String> = messages
            .iter()
            .flat_map(|m| m["tool_calls"].as_array().into_iter().flatten())
            .filter_map(|c| c["id"].as_str().map(str::to_owned))
            .collect();
        let enabled = wire != Wire::Chat
            && input.options.supports_vision
            && !input.options.privacy_mode
            && !self.policy.text_only;
        for row in self.history["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["role"] == "tool" && m["name"] == "browser_observe")
        {
            let parsed = if let Some(s) = row["content"].as_str() {
                serde_json::from_str(s).unwrap_or(Value::Null)
            } else {
                row["content"].clone()
            };
            let Some(handle) = parsed.get("browserImageArtifact") else {
                continue;
            };
            let core = row["toolCallId"].as_str().unwrap_or_default();
            let native = row["browserProviderCallId"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 512 && *s != core);
            let expected: Option<ToolArtifactRef> = serde_json::from_value(handle.clone()).ok();
            let associated = native.filter(|native| {
                row["browserTextOnly"] != true
                    && self.history["messages"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|m| m["toolCalls"].as_array().into_iter().flatten())
                        .filter(|c| {
                            c["id"] == core
                                && c["name"] == "browser_observe"
                                && c["browserProviderCallId"] == *native
                        })
                        .count()
                        == 1
            });
            if !ids.insert(core) {
                return Err(ModelError::new("browser_tool_call_binding_invalid"));
            }
            let native = associated.filter(|id| native_ids.insert(id.to_string()));
            let mut result_index = None;
            for (index, m) in messages.iter_mut().enumerate() {
                for call in m
                    .get_mut("tool_calls")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    if call["id"] == core
                        && call["function"]["name"] == "browser_observe"
                        && let Some(id) = native
                    {
                        call["id"] = json!(id);
                        if wire == Wire::Gemini {
                            call["browserNativeId"] = json!(id);
                        }
                    }
                }
                if m["role"] == "tool"
                    && m["name"] == "browser_observe"
                    && m["tool_call_id"] == core
                {
                    if result_index.replace(index).is_some() {
                        return Err(ModelError::new("browser_tool_call_binding_invalid"));
                    }
                    if let Some(id) = native {
                        m["tool_call_id"] = json!(id);
                    }
                }
            }
            let index = result_index.ok_or(ModelError::new("browser_tool_call_binding_invalid"))?;
            let record = if enabled && native.is_some() {
                PolicyStore::new(self.home)
                    .browser_image_gate(self.policy.workspace)
                    .ok()
                    .and_then(|g| {
                        g.resolve(self.policy.workspace, self.conversation, core)
                            .ok()
                    })
                    .filter(|b| Some(&b.artifact) == expected.as_ref())
            } else {
                None
            };
            if let (Some(record), Some(id)) = (record, native) {
                bound.push((record, id.to_owned()));
            } else {
                messages[index]["content"] = wire::browser::text_only(&messages[index]["content"])?;
            }
        }
        let store = ToolArtifactStore::new(self.home);
        let grants: Vec<_> = bound
            .iter()
            .map(|(b, _)| move |id: &str| id == b.grant_id)
            .collect();
        let results: Vec<_> = bound
            .iter()
            .zip(&grants)
            .map(|((b, call), check)| wire::browser::BrowserResult {
                artifact: &b.artifact,
                access: access(b, check),
                provider_call_id: call,
                text_only: false,
            })
            .collect();
        let (body, included) = wire::browser::encode_with_receipts(
            wire,
            &WireInput {
                messages: &messages,
                ..*input
            },
            &store,
            &results,
            cancel,
        )?;
        let records: Vec<_> = bound
            .into_iter()
            .filter_map(|(record, id)| included.contains(&id).then_some(record))
            .collect();
        let binding = (!records.is_empty()).then(|| SendBinding {
            home: self.home.to_owned(),
            workspace: self.policy.workspace.into(),
            records,
        });
        Ok((body, binding))
    }
}
