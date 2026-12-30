//! Validate the exact outgoing frame before recording a Worker attempt.
//! Holding the driver until send keeps the session and request number stable.
use super::*;
use crate::harness::process::{REQUEST_LIMIT, RequestLine};

pub(in crate::harness) struct PreparedPrompt<'a> {
    driver: &'a mut GenericAcpClientDriver,
    identity: RuntimeFrozenIdentity,
    session: String,
    request_id: u64,
    line: RequestLine,
    budget: Duration,
}

impl GenericAcpClientDriver {
    pub(in crate::harness) fn prepare_prompt(
        &mut self,
        identity: RuntimeFrozenIdentity,
        input: &str,
        images: &[ExternalImageAttachment],
    ) -> Result<PreparedPrompt<'_>, &'static str> {
        if self.turn.is_some() || self.pending.is_some() {
            return Err("runtime_invalid_transition");
        }
        if !images.is_empty() && !self.supports_image_prompt() {
            return Err("CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED");
        }
        // Text-only requests use the ordinary RPC budget, including JSON escaping.
        // Retain the prior separate text bound for prompts that include images.
        if input.len() > REQUEST_LIMIT || (!images.is_empty() && input.len() > FRAME_LIMIT / 8) {
            return Err("runtime_prompt_too_large");
        }
        let session = self.session.clone().ok_or("runtime_invalid_transition")?;
        let request_id = self
            .sequence
            .checked_add(1)
            .ok_or("runtime_message_limit")?;
        let prompt_blocks = if images.is_empty() {
            vec![json!({"type":"text","text":input})]
        } else {
            let mut blocks = Vec::with_capacity(images.len() + 1);
            for image in images {
                blocks.push(json!({
                    "type": "image",
                    "mimeType": image.mime_type,
                    "data": image.base64(),
                }));
            }
            if !input.trim().is_empty() {
                blocks.push(json!({"type":"text","text":input}));
            }
            blocks
        };
        let mut params = json!({"sessionId":session,"prompt":prompt_blocks});
        if self.wire_version == 2 {
            params["idempotencyKey"] = json!(identity.attempt_id);
        }
        // Keep the frozen identity immutable after `freeze()` so `transcript.receipt()`
        // always matches `last_frozen` even when speed negotiation differs (r45 Chain B).
        let (limit, budget, oversized) = if images.is_empty() {
            (REQUEST_LIMIT, WRITE_BUDGET, "runtime_prompt_too_large")
        } else {
            (
                MULTIMODAL_FRAME_LIMIT,
                MULTIMODAL_WRITE_TIMEOUT,
                "CONVERSATION_ATTACHMENT_TOO_LARGE",
            )
        };
        let payload =
            json!({"jsonrpc":"2.0","id":request_id,"method":"session/prompt","params":params});
        let line = RequestLine::encode(&payload, limit).map_err(|_| oversized)?;
        Ok(PreparedPrompt {
            driver: self,
            identity,
            session,
            request_id,
            line,
            budget,
        })
    }
}

impl PreparedPrompt<'_> {
    pub(in crate::harness) fn identity(&self) -> &RuntimeFrozenIdentity {
        &self.identity
    }

    pub(in crate::harness) fn session(&self) -> &str {
        &self.session
    }

    pub(in crate::harness) async fn send(
        self,
        transcript: HarnessTranscript,
    ) -> Result<(), &'static str> {
        let Self {
            driver,
            identity,
            session,
            request_id,
            line,
            budget,
        } = self;
        transcript.begin(&identity, &session)?;
        driver.prompt_rpc_error_code = None;
        driver.usage_fields = json!({});
        // Record dispatch before the interruptible write. A partially sent
        // prompt never returns this connection to the idle pool.
        driver.turn = Some(Turn {
            request_id,
            acknowledged: false,
            running: false,
            terminal: None,
            keep_process: true,
            seen_approvals: HashSet::new(),
            identity,
            transcript,
        });
        driver.sequence = request_id;
        let start = tokio::time::Instant::now();
        tokio::time::timeout(budget, driver.cli.send_prepared(line))
            .await
            .map_err(|_| driver.timed_out("session/prompt", "write", budget, start))?
            .map_err(|_| "runtime_disconnected")
    }
}
