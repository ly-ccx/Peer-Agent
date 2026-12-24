use super::*;
impl NativeModel {
    fn context_output_reserve(&self, window: u64) -> u64 {
        self.generation
            .max_output_tokens
            .map_or(4096u64.min(window / 4), |limit| limit.max(1.0) as u64)
    }

    pub(super) fn freeze(&self, body: Value) -> Result<PreparedRequest<'_>, ModelError> {
        wire::check_limit(&body)?;
        let bytes =
            serde_json::to_vec(&body).map_err(|_| ModelError::new("model_request_invalid"))?;
        let fingerprint = format!("{:x}", Sha256::digest(&bytes));
        Ok(PreparedRequest {
            owner: self,
            browser_images: None,
            prefix_metrics: None,
            inherited_memory: false,
            body,
            bytes: bytes.into(),
            fingerprint,
        })
    }
}

// Admission estimate for the main Bot and delegated work. Binary media
// retain the wire byte ceiling; their encoded bytes are not text tokens.
impl PreparedRequest<'_> {
    pub fn check_project_context_estimate(&self) -> Result<(), ModelError> {
        if self
            .project_context_usage()
            .is_some_and(|(estimated, window)| estimated > window)
        {
            return Err(ModelError::new("context_length_exceeded"));
        }
        Ok(())
    }

    pub fn project_context_pressure(&self) -> bool {
        self.project_context_usage()
            .is_some_and(|(estimated, window)| {
                estimated.saturating_mul(100) >= window.saturating_mul(85)
            })
    }

    fn project_context_usage(&self) -> Option<(u64, u64)> {
        let window = self.owner.context_window?;
        let reserve = self.owner.context_output_reserve(window);
        let estimated_input = wire_text_bytes(&self.body).div_ceil(3) as u64;
        Some((estimated_input.saturating_add(reserve), window))
    }
}

fn wire_text_bytes(value: &Value) -> usize {
    match value {
        Value::String(value) if value.starts_with("data:image/") => 3072,
        Value::String(value) => value.len() + 2,
        Value::Array(items) => {
            2 + items
                .iter()
                .map(|item| 1 + wire_text_bytes(item))
                .sum::<usize>()
        }
        Value::Object(fields) => {
            2 + fields
                .iter()
                .map(|(key, value)| {
                    let binary = matches!(key.as_str(), "data")
                        && (fields.contains_key("mimeType") || fields.contains_key("media_type"));
                    key.len() + 4 + if binary { 3072 } else { wire_text_bytes(value) }
                })
                .sum::<usize>()
        }
        _ => 8,
    }
}
