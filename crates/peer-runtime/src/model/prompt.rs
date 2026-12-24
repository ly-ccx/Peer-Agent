//! Per-request projection only. No provider handle or conversation state is cached here.
use super::{ModelError, NativeModel, Value, wire::Wire};
use serde_json::json;
use sha2::{Digest, Sha256};

pub struct PromptScope<'a> {
    pub workspace_id: &'a str,
    pub bot_id: &'a str,
    pub policy_revision: u64,
    pub memory_policy_epoch: u64,
    pub revocation_epochs: [u64; 2],
    pub memory_allowed: bool,
    pub text_only_fallback: bool,
}

pub struct CompiledStaticPrefix {
    stable_system_blocks: String,
    tools: Value,
    prefix_fingerprint: String,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn name(tool: &Value) -> &str {
    tool.get("function").unwrap_or(tool)["name"]
        .as_str()
        .unwrap_or_default()
}

pub(super) fn canonical_tools(definitions: &Value) -> Value {
    let mut tools = definitions.clone();
    tools.sort_all_objects();
    if let Some(list) = tools.as_array_mut() {
        list.sort_by(|a, b| {
            name(a)
                .cmp(name(b))
                .then_with(|| a.to_string().cmp(&b.to_string()))
        });
    }
    tools
}

impl CompiledStaticPrefix {
    pub fn compile(scope: PromptScope<'_>, model: &str, system: &str, definitions: &Value) -> Self {
        let tools = canonical_tools(definitions);
        // Use a framed tuple, never delimiter-joined identifiers. The short routing
        // hint is not the isolation boundary: the full digest precedes any text.
        let tool_digest = digest(tools.to_string().as_bytes());
        let prefix_fingerprint = digest(
            json!([
                "peer:v1",
                scope.workspace_id,
                scope.bot_id,
                model,
                scope.policy_revision,
                tool_digest,
                scope.memory_policy_epoch,
                scope.revocation_epochs,
                scope.memory_allowed,
                scope.text_only_fallback
            ])
            .to_string()
            .as_bytes(),
        );
        Self {
            stable_system_blocks: format!("[peer:v1:{prefix_fingerprint}]\n{system}"),
            tools,
            prefix_fingerprint,
        }
    }

    pub fn with_delta<'a>(&'a self, delta: &'a str) -> ModelPrompt<'a> {
        ModelPrompt {
            system: &self.stable_system_blocks,
            tools: &self.tools,
            compiled: Some((self, delta)),
        }
    }
}

pub struct ModelPrompt<'a> {
    pub(super) system: &'a str,
    pub(super) tools: &'a Value,
    compiled: Option<(&'a CompiledStaticPrefix, &'a str)>,
}

impl<'a> ModelPrompt<'a> {
    pub(super) fn plain(system: &'a str, tools: &'a Value) -> Self {
        Self {
            system,
            tools,
            compiled: None,
        }
    }

    pub(super) fn stable_system(&self) -> Option<&str> {
        self.compiled
            .map(|(prefix, _)| prefix.stable_system_blocks.as_str())
    }

    pub(super) fn finish(
        &self,
        model: &NativeModel,
        body: &mut Value,
    ) -> Result<Option<PrefixMetrics>, ModelError> {
        let Some((prefix, delta)) = self.compiled else {
            return Ok(None);
        };
        if model.supports_prompt_cache_key() {
            body["prompt_cache_key"] =
                json!(format!("peer:v1:{}", &prefix.prefix_fingerprint[..16]));
        }
        let (field, skip) = match model.wire {
            Wire::Responses => ("input", 0),
            Wire::Gemini => ("contents", 0),
            Wire::Anthropic => ("messages", 0),
            Wire::Chat => ("messages", 1),
        };
        let invalid = || ModelError::new("model_prompt_boundary_invalid");
        let rows = body[field].as_array_mut().ok_or_else(invalid)?;
        let end = rows.len().saturating_sub(usize::from(
            rows.last().is_some_and(|m| m["role"] == "user"),
        ));
        let committed = rows.get(skip..end).ok_or_else(invalid)?;
        let mut counter = ByteCount::default();
        serde_json::to_writer(&mut counter, committed).map_err(|_| invalid())?;
        let committed_history_bytes = counter.0;
        // Materialization, continuation replay and browser evidence binding must
        // finish first. Never change a tool output or splice a call/result pair.
        if !delta.is_empty() {
            let last = rows.last_mut().ok_or_else(invalid)?;
            if last["role"] == "user" {
                let parts = match model.wire {
                    Wire::Gemini => "parts",
                    _ => "content",
                };
                if let Some(text) = last[parts].as_str() {
                    last[parts] = json!(format!("{text}\n\n{delta}"));
                } else {
                    last[parts]
                        .as_array_mut()
                        .ok_or_else(invalid)?
                        .push(match model.wire {
                            Wire::Gemini => json!({"text":delta}),
                            Wire::Responses => json!({"type":"input_text","text":delta}),
                            _ => json!({"type":"text","text":delta}),
                        });
                }
            } else if model.wire == Wire::Chat && last["role"] == "tool" {
                rows.push(json!({"role":"user","content":delta}));
            } else if model.wire == Wire::Responses && last["type"] == "function_call_output" {
                rows.push(json!({"role":"user","content":[{"type":"input_text","text":delta}]}));
            } else {
                return Err(invalid());
            }
        }
        Ok(Some(PrefixMetrics {
            stable_bytes: self.system.len(),
            stable_digest: digest(self.system.as_bytes()),
            tools_digest: digest(body["tools"].to_string().as_bytes()),
            committed_history_bytes,
            delta_bytes: delta.len(),
        }))
    }
}

impl NativeModel {
    fn supports_prompt_cache_key(&self) -> bool {
        self.generation.prompt_caching != Some(false)
            && self.endpoint.scheme() == "https"
            && self.endpoint.host_str() == Some("api.openai.com")
            && self.endpoint.port_or_known_default() == Some(443)
            && matches!(
                (self.wire, self.endpoint.path()),
                (Wire::Chat, "/v1/chat/completions") | (Wire::Responses, "/v1/responses")
            )
    }
}

// Count the actual encoded history without allocating another copy of media.
#[derive(Default)]
struct ByteCount(usize);

impl std::io::Write for ByteCount {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) struct PrefixMetrics {
    stable_bytes: usize,
    stable_digest: String,
    tools_digest: String,
    committed_history_bytes: usize,
    delta_bytes: usize,
}

impl PrefixMetrics {
    pub(super) fn record(&self) {
        crate::diagnostics::stderr_line(format_args!(
            "prompt_cache stable_prefix_bytes={} stable_prefix_sha256_prefix={} tool_schema_sha256_prefix={} committed_history_bytes={} volatile_delta_bytes={}",
            self.stable_bytes,
            &self.stable_digest[..16],
            &self.tools_digest[..16],
            self.committed_history_bytes,
            self.delta_bytes
        ));
    }
}

#[cfg(test)]
mod tests;
