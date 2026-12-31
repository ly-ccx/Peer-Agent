//! Count the frozen encoder output, never rebuild a different canonical input.
use super::*;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderTokenCount {
    pub input_tokens: u64,
    pub source: &'static str,
    pub request_fingerprint: String,
}

fn count_endpoint(model: &NativeModel) -> Option<(reqwest::Url, &'static str)> {
    if model
        .generation
        .auth_method
        .as_deref()
        .is_some_and(|a| a != "api_key")
    {
        return None;
    }
    let mut endpoint = model.endpoint.clone();
    let (path, field) = match model.wire {
        wire::Wire::Anthropic => (
            format!(
                "{}/messages/count_tokens",
                endpoint.path().strip_suffix("/messages")?
            ),
            "input_tokens",
        ),
        wire::Wire::Gemini => {
            let prefix = endpoint.path().strip_suffix(":streamGenerateContent")?;
            if !prefix.ends_with(&format!(
                "/models/{}",
                model.model.strip_prefix("models/").unwrap_or(&model.model)
            )) {
                return None;
            }
            (format!("{prefix}:countTokens"), "totalTokens")
        }
        _ => return None,
    };
    endpoint.set_path(&path);
    endpoint.set_query(None);
    Some((endpoint, field))
}
impl NativeModel {
    pub fn supports_input_count(&self) -> bool {
        count_endpoint(self).is_some()
    }
}
impl PreparedRequest<'_> {
    fn count_request(&self) -> Option<(reqwest::Url, Value, &'static str)> {
        if self.browser_images.is_some() {
            return None;
        }
        let (endpoint, field) = count_endpoint(self.owner)?;
        let mut body = self.body.clone();
        if self.owner.wire == wire::Wire::Anthropic {
            let fields = body.as_object_mut()?;
            fields.shift_remove("stream");
            fields.shift_remove("max_tokens");
        } else {
            body["model"] = Value::String(format!(
                "models/{}",
                self.owner
                    .model
                    .strip_prefix("models/")
                    .unwrap_or(&self.owner.model)
            ));
            body = serde_json::json!({"generateContentRequest":body});
        }
        Some((endpoint, body, field))
    }

    /// Unavailable counters remain observed-only. Count errors are advisory to
    /// generation; the accounting pipeline owns explicit degradation/recount.
    /// This request has no model-turn usage observation or execution authority.
    pub async fn count_input_tokens(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Option<ProviderTokenCount>, ModelError> {
        self.count_admitted(cancel, &|| Ok(())).await
    }

    async fn count_admitted<G>(
        &self,
        cancel: &CancellationToken,
        admit: &(impl Fn() -> Result<G, ModelError> + Sync),
    ) -> Result<Option<ProviderTokenCount>, ModelError> {
        let Some((endpoint, body, field)) = self.count_request() else {
            return Ok(None);
        };
        let bytes = serde_json::to_vec(&body)
            .map_err(|_| ModelError::new("context_count_request_invalid"))?;
        let request = self
            .owner
            .request_builder(endpoint, "application/json", cancel)
            .await?
            .body(bytes);
        let read = async {
            let mut response =
                send_admitted(request, admit)
                    .await
                    .map_err(|error| match error.code {
                        "model_timeout" => ModelError::new("context_count_timeout"),
                        "model_transport_failed" => {
                            ModelError::new("context_count_transport_failed")
                        }
                        _ => error,
                    })?;
            if !response.status().is_success() {
                return Err(ModelError::new("context_count_rejected"));
            }
            if !response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|h| h.to_str().ok())
                .is_some_and(|s| {
                    s.split(';')
                        .next()
                        .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"))
                })
            {
                return Err(ModelError::new("context_count_content_type_invalid"));
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| ModelError::new("context_count_interrupted"))?
            {
                if bytes.len().saturating_add(chunk.len()) > 16_384 {
                    return Err(ModelError::new("context_count_limit"));
                }
                bytes.extend_from_slice(&chunk);
            }
            let payload = decode(&bytes, 16_384)
                .map_err(|_| ModelError::new("context_count_response_invalid"))?;
            let tokens = payload[field]
                .as_f64()
                .filter(|n| {
                    n.is_finite() && *n >= 0.0 && *n <= 9_007_199_254_740_991.0 && n.fract() == 0.0
                })
                .ok_or(ModelError::new("context_count_response_invalid"))?
                as u64;
            Ok(Some(ProviderTokenCount {
                input_tokens: tokens,
                source: "provider_count_api",
                request_fingerprint: self.fingerprint.clone(),
            }))
        };
        tokio::select! {biased;_=cancel.cancelled()=>Err(ModelError::new("CANCELLED")),result=tokio::time::timeout(self.owner.deadline.min(Duration::from_secs(10)),read)=>result.unwrap_or_else(|_|Err(ModelError::new("context_count_timeout")))}
    }
}

/// Only a provider count of these frozen bytes can block the *initial*
/// handoff. A missing capacity, unsupported counter, or unavailable count
/// leaves the complete request intact for the provider to adjudicate.
impl PreparedRequest<'_> {
    // Only use the limit carried by this exact request. The normal 85%
    // pressure heuristic and its estimated reserve cannot prove overflow.
    fn handoff_output_reserve(&self) -> u64 {
        match self.owner.wire {
            wire::Wire::Anthropic => self.body["max_tokens"].as_u64(),
            wire::Wire::Gemini => self.body["generationConfig"]["maxOutputTokens"].as_u64(),
            _ => None,
        }
        .unwrap_or(0)
    }

    pub async fn handoff_overflow<G>(
        &self,
        cancel: &CancellationToken,
        admit: &(impl Fn() -> Result<G, ModelError> + Sync),
    ) -> Result<bool, ModelError> {
        if cancel.is_cancelled() {
            return Err(ModelError::new("CANCELLED"));
        }
        let Some(window) = self.owner.context_window.filter(|n| *n > 0) else {
            return Ok(false);
        };
        let count = self.count_admitted(cancel, admit).await;
        if cancel.is_cancelled() {
            return Err(ModelError::new("CANCELLED"));
        }
        match count {
            Ok(Some(count))
                if count.request_fingerprint == self.fingerprint && count.input_tokens > 0 =>
            {
                Ok(exceeds_capacity(
                    count.input_tokens,
                    window,
                    self.handoff_output_reserve(),
                ))
            }
            Err(err) if !err.code.starts_with("context_count_") => Err(err),
            _ => Ok(false),
        }
    }
}

fn exceeds_capacity(input: u64, window: u64, reserve: u64) -> bool {
    input > window.saturating_sub(reserve)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handoff_capacity_does_not_use_the_proactive_pressure_threshold() {
        assert!(!exceeds_capacity(8_950, 10_000, 1_000));
        assert!(!exceeds_capacity(9_000, 10_000, 1_000));
        assert!(exceeds_capacity(9_001, 10_000, 1_000));
    }
    #[test]
    fn count_payloads_match_the_actual_current_ts_adapters() {
        let fixtures: Value = serde_json::from_str(include_str!(
            "../../../../packages/protocol/contracts/native-cli/model-counts.json"
        ))
        .unwrap();
        for case in fixtures["cases"].as_array().unwrap() {
            let wire: wire::Wire = serde_json::from_value(case["wire"].clone()).unwrap();
            let input = &case["input"];
            let model = NativeModel::new(
                ModelConfig {
                    endpoint: if wire == wire::Wire::Anthropic {
                        "https://count.invalid/v1/messages".into()
                    } else {
                        format!(
                            "https://count.invalid/v1beta/models/{}:streamGenerateContent?alt=sse",
                            input["model"].as_str().unwrap()
                        )
                    },
                    model: input["model"].as_str().unwrap().into(),
                    provider: "fixture".into(),
                    wire,
                    generation: serde_json::from_value(input.clone()).unwrap(),
                },
                None,
                Duration::from_secs(2),
            )
            .unwrap();
            let body = wire::encode(
                wire,
                &wire::WireInput {
                    model: &model.model,
                    system: input["system"].as_str().unwrap(),
                    stable_system: input["stableSystem"].as_str(),
                    messages: input["messages"].as_array().unwrap(),
                    tools: input["tools"].as_array().map(Vec::as_slice),
                    options: &model.generation,
                },
            )
            .unwrap();
            let bytes = serde_json::to_vec(&body).unwrap();
            let fingerprint = format!("{:x}", Sha256::digest(&bytes));
            let request = PreparedRequest {
                prefix_metrics: None,
                owner: &model,
                browser_images: None,
                inherited_memory: false,
                body,
                bytes: bytes.into(),
                fingerprint,
            };
            assert_eq!(
                request.count_request().unwrap().1,
                case["expected"],
                "{}",
                case["name"]
            );
        }
    }
}
