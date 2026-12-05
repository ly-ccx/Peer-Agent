use super::*;
impl NativeModel {
    pub(super) fn freeze(&self, body: Value) -> Result<PreparedRequest<'_>, ModelError> {
        wire::check_limit(&body)?;
        let bytes =
            serde_json::to_vec(&body).map_err(|_| ModelError::new("model_request_invalid"))?;
        let fingerprint = format!("{:x}", Sha256::digest(&bytes));
        Ok(PreparedRequest {
            owner: self,
            browser_images: None,
            inherited_memory: false,
            body,
            bytes: bytes.into(),
            fingerprint,
        })
    }
}

// Admission estimate for the main Bot's custom cognition loop. Binary media
// retain the wire byte ceiling; their encoded bytes are not text tokens.
impl PreparedRequest<'_> {
    pub fn check_project_context_estimate(&self) -> Result<(), ModelError> {
        let Some(window) = self.owner.context_window else {
            return Ok(());
        };
        let reserve = self
            .owner
            .generation
            .max_output_tokens
            .map_or(4096u64.min(window / 4), |limit| limit.max(1.0) as u64);
        let estimated_input = wire_text_bytes(&self.body).div_ceil(3) as u64;
        if estimated_input.saturating_add(reserve) > window {
            return Err(ModelError::new("context_length_exceeded"));
        }
        Ok(())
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
