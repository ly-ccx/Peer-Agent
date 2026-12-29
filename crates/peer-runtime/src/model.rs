//! Wire owns request formatting and streaming. It cannot execute tools.
use crate::{CancellationToken, credentials::Secret};
use peer_protocol::{JsonLimits, decode_json_bounded};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
mod authentication;
pub use crate::model_oauth::AccountRenewal;
mod browser_images;
pub use browser_images::{ADMISSION_CHANGED as BROWSER_IMAGE_ADMISSION_CHANGED, BrowserHistory};
mod observation;
pub(crate) use observation::ModelObservation;
mod continuation;
pub(crate) use continuation::Continuation as ModelContinuation;
mod media;
mod tool_results;
pub(crate) use tool_results::ToolResultEncoding;
mod count;
pub(crate) mod grok;
mod prompt;
pub use prompt::{CompiledStaticPrefix, ModelPrompt, PromptScope};
mod request;
mod retry;
pub use count::ProviderTokenCount;
const TOOL_ARGUMENT_BYTES: usize = 1024 * 1024;
mod reply_draft;
mod sse;
pub use continuation::LiveHistory;
mod error;
pub(crate) mod gemini_error;
pub(crate) mod pricing;
#[cfg(feature = "local-selftest")]
mod selftest;
mod sse_frame;
mod stream;
mod usage;
pub use error::{ModelError, ModelFailurePhase, ModelRequestObservation};
pub use retry::{
    ModelRetry, ModelRetryNotice, SAME_PROVIDER_RETRY_DELAYS_MS, SameProviderRetryPolicy,
};
pub mod wire;
pub(crate) use wire::REQUEST_BYTES;
#[cfg(feature = "test-fixtures")]
type FixtureResponse = Arc<dyn Fn(&[u8]) -> String + Send + Sync>;

#[derive(Clone)]
pub struct NativeModel {
    #[cfg(feature = "test-fixtures")]
    fixture_response: Option<FixtureResponse>,
    network: Arc<crate::network::Network>,
    endpoint: reqwest::Url,
    model: String,
    provider: String,
    provider_id: Option<String>,
    authentication: Arc<authentication::Access>,
    deadline: Duration,
    wire: wire::Wire,
    generation: wire::GenerationOptions,
    binding: String,
    context_window: Option<u64>,
    headers: reqwest::header::HeaderMap,
    compatibility: Option<Arc<grok::Compatibility>>,
    pricing: Arc<pricing::RequestPricing>,
}
/// An encoded request bound to the exact provider instance that built it.
/// Preflight counting and all physical sends use its original immutable wire bytes.
pub struct PreparedRequest<'a> {
    pub(crate) inherited_memory: bool,
    owner: &'a NativeModel,
    browser_images: Option<browser_images::SendBinding>,
    prefix_metrics: Option<prompt::PrefixMetrics>,
    body: Value,
    bytes: bytes::Bytes,
    fingerprint: String,
}
impl PreparedRequest<'_> {
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}
pub struct ModelConfig {
    pub endpoint: String,
    pub model: String,
    pub provider: String,
    pub wire: wire::Wire,
    pub generation: wire::GenerationOptions,
}
pub struct ModelToolCall {
    pub name: String,
    pub arguments: Value,
    /// Original provider identity and arguments for Chat calls and associated browser results.
    pub native_chat: Option<(String, String)>,
}
pub struct ModelTurn {
    pub content: String,
    pub thinking: String,
    pub calls: Vec<ModelToolCall>,
    pub usage: Option<Value>,
    pub request_fingerprint: String,
    pub request_spend: Option<Arc<peer_protocol::RequestSpend>>,
    pub(crate) continuation: Option<continuation::Continuation>,
}

impl ModelTurn {
    /// Reconstruct the single call selected from a stopped tool journal. No
    /// provider request, text delta, spend or opaque continuation is replayed.
    pub fn recovered_tool_call(call: ModelToolCall) -> Self {
        Self {
            content: String::new(),
            thinking: String::new(),
            calls: vec![call],
            usage: None,
            request_fingerprint: String::new(),
            request_spend: None,
            continuation: None,
        }
    }

    /// Parse normalized provider usage quantities into canonical `UsageAmounts`.
    pub fn usage_amounts(&self) -> Option<peer_protocol::UsageAmounts> {
        self.usage
            .as_ref()
            .filter(|v| !v.is_null())
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }
}

pub enum ModelDelta<'a> {
    Text(&'a str),
    Thinking(&'a str),
    ToolIntent,
    /// Replacement preview of one structured reply's root text, never execution evidence.
    ReplyDraft(&'a str),
}

impl NativeModel {
    pub(crate) fn with_pricing(mut self, pricing: pricing::RequestPricing) -> Self {
        self.pricing = Arc::new(pricing);
        self
    }

    fn is_official_gemini(&self) -> bool {
        self.wire == wire::Wire::Gemini
            && self.endpoint.scheme() == "https"
            && self.endpoint.host_str() == Some("generativelanguage.googleapis.com")
            && self.endpoint.port_or_known_default() == Some(443)
    }
    pub fn context_window(&self) -> Option<u64> {
        self.context_window
    }
    pub fn with_context_window(mut self, window: Option<u64>) -> Self {
        self.context_window = window;
        self
    }
    pub(crate) fn with_headers(mut self, headers: reqwest::header::HeaderMap) -> Self {
        self.headers = headers;
        self
    }
    pub(crate) fn with_oauth(mut self, oauth: Option<crate::model_oauth::ModelOAuth>) -> Self {
        if let Some(oauth) = oauth {
            self.authentication = Arc::new(authentication::Access::OAuth(Box::new(oauth)));
        }
        self
    }
    pub(crate) fn with_compatibility(
        mut self,
        home: &std::path::Path,
        auth: &str,
    ) -> Result<Self, ModelError> {
        if auth == "oauth_grok" {
            self.compatibility = Some(Arc::new(grok::Compatibility::new(home)?));
        }
        Ok(self)
    }
    #[cfg(feature = "test-fixtures")]
    pub fn with_grok_compatibility_fixture(
        self,
        home: &std::path::Path,
    ) -> Result<Self, ModelError> {
        if !home.join(".native-cli-fixture").is_file()
            || !home.join(".native-model-oauth-fixture.json").is_file()
        {
            return Err(ModelError::new("model_oauth_fixture_denied"));
        }
        self.with_compatibility(home, "oauth_grok")
    }

    pub(crate) fn validate_saved_media(&self, history: &Value) -> Result<(), ModelError> {
        media::admit(history, self.wire)
    }
    /// Size of the actual encoder's tool field, measured independently from
    /// history and cached system context.
    pub fn tool_definition_bytes(&self, tools: &[Value]) -> Result<usize, ModelError> {
        let body = wire::encode_runtime(
            self.wire,
            &wire::WireInput {
                model: &self.model,
                system: "",
                stable_system: None,
                messages: &[serde_json::json!({"role":"user","content":"Capacity probe"})],
                tools: Some(tools),
                options: &self.generation,
            },
        )?;
        serde_json::to_vec(&body["tools"])
            .map(|bytes| bytes.len())
            .map_err(|_| ModelError::new("model_request_invalid"))
    }

    pub fn fast_mode(&self) -> bool {
        self.generation.fast_mode
    }
    pub fn reasoning_effort(&self) -> Option<&str> {
        self.generation
            .supports_reasoning
            .then_some(self.generation.effort.as_str())
    }
    pub fn model_id(&self) -> &str {
        &self.model
    }
    pub fn provider(&self) -> &str {
        &self.provider
    }
    pub(crate) fn with_provider_id(mut self, provider_id: Option<&str>) -> Self {
        self.provider_id = provider_id.map(str::to_owned);
        self
    }
    pub fn provider_id(&self) -> &str {
        self.provider_id.as_deref().unwrap_or(&self.provider)
    }
    /// The loader records modelProviderId (catalog entry), whereas a caller
    /// injecting a model without a catalog id supplies its channel directly.
    pub fn matches_catalog_route(&self, channel: &str, entry: Option<&str>, model: &str) -> bool {
        self.model_id() == model
            && match self.provider_id.as_deref() {
                Some(id) => id == entry.unwrap_or(channel),
                None => self.provider == channel,
            }
    }
    /// Start a fresh turn on this exact, already loaded route. Keep the channel,
    /// wire mapping, account, transport and fast mode. Never mutate an in-flight
    /// request or carry its live message binding over to another generation.
    pub fn with_catalog_effort(
        &self,
        resolved: &crate::model_catalog::ExecSelection,
    ) -> Result<Self, ModelError> {
        let entry = &resolved.entry;
        let effort = resolved.selection["reasoningEffort"]
            .as_str()
            .ok_or_else(|| ModelError::new("model_effort_unsupported"))?;
        if !entry.available
            || !self.matches_catalog_route(
                &entry.provider_id,
                entry.entry_id.as_deref(),
                &entry.model_id,
            )
            || !self.generation.supports_reasoning
            || !entry
                .supported_reasoning_efforts
                .iter()
                .any(|v| v == effort)
        {
            return Err(ModelError::new("model_effort_unsupported"));
        }
        let mut next = self.clone();
        next.generation.effort = effort.to_owned();
        next.binding = uuid::Uuid::new_v4().to_string();
        Ok(next)
    }

    /// Stable routing identity for local checkpoints, not an authentication token.
    pub fn checkpoint_route(&self) -> String {
        format!(
            "{:x}",
            Sha256::digest(format!("{:?}\n{}", self.wire, self.endpoint).as_bytes())
        )
    }
    pub fn new(
        config: ModelConfig,
        secret: Option<Secret>,
        deadline: Duration,
    ) -> Result<Self, ModelError> {
        let endpoint = reqwest::Url::parse(&config.endpoint)
            .map_err(|_| ModelError::new("model_endpoint_invalid"))?;
        if !matches!(endpoint.scheme(), "https" | "http")
            || endpoint.host_str().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.fragment().is_some()
            || (endpoint.query().is_some()
                && !(config.wire == wire::Wire::Gemini && endpoint.query() == Some("alt=sse")))
            || config.model.is_empty()
            || config.model.len() > 512
            || config.provider.is_empty()
            || config.provider.len() > 200
            || deadline.is_zero()
            || deadline > Duration::from_secs(600)
        {
            return Err(ModelError::new("model_config_invalid"));
        }
        let network = crate::network::Network::new().map_err(|e| ModelError::new(e.0))?;
        // A live cache cannot cross provider instances, even when two channels
        // share the same endpoint and model name with different credentials.
        let binding = uuid::Uuid::new_v4().to_string();
        Ok(Self {
            #[cfg(feature = "test-fixtures")]
            fixture_response: None,
            network: Arc::new(network),
            endpoint,
            model: config.model,
            provider: config.provider,
            provider_id: None,
            authentication: Arc::new(authentication::Access::from_key(secret)),
            deadline,
            wire: config.wire,
            generation: config.generation,
            binding,
            context_window: None,
            headers: reqwest::header::HeaderMap::new(),
            compatibility: None,
            pricing: Arc::default(),
        })
    }
    /// Replace only the transport. Keep the encoded bytes, admission,
    /// cancellation, stream decoder and native turn lifecycle intact.
    #[cfg(feature = "test-fixtures")]
    pub fn with_fixture_stream(
        mut self,
        respond: impl Fn(&[u8]) -> String + Send + Sync + 'static,
    ) -> Self {
        self.fixture_response = Some(Arc::new(respond));
        self
    }
    pub async fn turn(
        &self,
        context: &str,
        history: &Value,
        tools: &Value,
        cancel: &CancellationToken,
    ) -> Result<ModelTurn, ModelError> {
        self.turn_with_history(context, history, tools, &LiveHistory::default(), cancel)
            .await
    }
    pub async fn turn_with_history(
        &self,
        context: &str,
        history: &Value,
        tools: &Value,
        live: &LiveHistory,
        cancel: &CancellationToken,
    ) -> Result<ModelTurn, ModelError> {
        self.prepare_request(context, history, tools, live)?
            .send(cancel)
            .await
    }
    /// Run a model turn that materializes oversized tool results (> 6000 UTF-16 chars)
    /// into `<home>/conversations/<conversation_id>.tool-results/` before wire encoding,
    /// matching `ContextPipeline::result_views`, while forwarding streaming text/thinking deltas.
    #[allow(clippy::too_many_arguments)]
    pub async fn turn_with_materialized_history_and_deltas(
        &self,
        home: &std::path::Path,
        conversation_id: &str,
        context: &str,
        history: &Value,
        tools: &Value,
        live: &LiveHistory,
        cancel: &CancellationToken,
        publish: impl std::ops::AsyncFnMut(ModelDelta<'_>) -> Result<(), ModelError>,
    ) -> Result<ModelTurn, ModelError> {
        self.prepare_materialized_request(
            home,
            conversation_id,
            context,
            history,
            tools,
            live,
            cancel,
        )
        .await?
        .send_with_deltas(cancel, None, publish)
        .await
    }

    /// Freeze a logical inference request after materializing its tool-result views.
    #[allow(clippy::too_many_arguments)]
    pub async fn prepare_materialized_request<'a>(
        &'a self,
        home: &std::path::Path,
        conversation_id: &str,
        context: &str,
        history: &Value,
        tools: &Value,
        live: &LiveHistory,
        cancel: &CancellationToken,
    ) -> Result<PreparedRequest<'a>, ModelError> {
        self.prepare_browser_history(
            home,
            conversation_id,
            context,
            history,
            tools,
            live,
            cancel,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn prepare_browser_history<'a>(
        &'a self,
        home: &std::path::Path,
        conversation_id: &str,
        context: &str,
        history: &Value,
        tools: &Value,
        live: &LiveHistory,
        cancel: &CancellationToken,
        browser: Option<BrowserHistory<'_>>,
    ) -> Result<PreparedRequest<'a>, ModelError> {
        self.prepare_prompt_history(
            home,
            conversation_id,
            ModelPrompt::plain(context, tools),
            history,
            live,
            cancel,
            browser,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn prepare_prompt_history<'a>(
        &'a self,
        home: &std::path::Path,
        conversation_id: &str,
        prompt: ModelPrompt<'_>,
        history: &Value,
        live: &LiveHistory,
        cancel: &CancellationToken,
        browser: Option<BrowserHistory<'_>>,
    ) -> Result<PreparedRequest<'a>, ModelError> {
        let sources = ToolResultEncoding::collect(history)?;
        let home_buf = home.to_path_buf();
        let conv = conversation_id.to_owned();
        let mat_cancel = cancel.clone();
        let encoding =
            tokio::task::spawn_blocking(move || sources.materialize(&home_buf, &conv, &mat_cancel))
                .await
                .map_err(|_| ModelError::new("model_tool_result_encoding_unavailable"))??;
        let source = browser.map(|policy| browser_images::Source {
            home,
            conversation: conversation_id,
            policy,
            history,
        });
        self.prepare_with_browser(prompt, history, live, &encoding, source.as_ref(), &|| {
            cancel.is_cancelled()
        })
    }
    /// Run a model turn that materializes oversized tool results (> 6000 UTF-16 chars)
    /// into `<home>/conversations/<conversation_id>.tool-results/` before wire encoding,
    /// matching `ContextPipeline::result_views`.
    #[allow(clippy::too_many_arguments)]
    pub async fn turn_with_materialized_history(
        &self,
        home: &std::path::Path,
        conversation_id: &str,
        context: &str,
        history: &Value,
        tools: &Value,
        live: &LiveHistory,
        cancel: &CancellationToken,
    ) -> Result<ModelTurn, ModelError> {
        self.turn_with_materialized_history_and_deltas(
            home,
            conversation_id,
            context,
            history,
            tools,
            live,
            cancel,
            async |_: ModelDelta<'_>| Ok(()),
        )
        .await
    }
    pub fn prepare_request<'a>(
        &'a self,
        context: &str,
        history: &Value,
        tools: &Value,
        live: &LiveHistory,
    ) -> Result<PreparedRequest<'a>, ModelError> {
        let encoding = ToolResultEncoding::collect(history)?.inline()?;
        self.prepare_request_with_tool_results(context, history, tools, live, &encoding)
    }
    pub(crate) fn prepare_request_with_tool_results<'a>(
        &'a self,
        context: &str,
        history: &Value,
        tools: &Value,
        live: &LiveHistory,
        encoding: &ToolResultEncoding,
    ) -> Result<PreparedRequest<'a>, ModelError> {
        self.prepare_with_browser(
            ModelPrompt::plain(context, tools),
            history,
            live,
            encoding,
            None,
            &|| false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_with_browser<'a>(
        &'a self,
        prompt: ModelPrompt<'_>,
        history: &Value,
        live: &LiveHistory,
        encoding: &ToolResultEncoding,
        source: Option<&browser_images::Source<'_>>,
        cancel: &impl Fn() -> bool,
    ) -> Result<PreparedRequest<'a>, ModelError> {
        media::admit(history, self.wire)?;
        let mut messages = continuation::lower(history)?;
        live.ensure_browser_replay_allowed()?;
        live.apply(&self.binding, &mut messages);
        encoding.apply_lowered(&mut messages)?;
        let canonical;
        let tools = if prompt.stable_system().is_some() {
            prompt.tools
        } else {
            canonical = prompt::canonical_tools(prompt.tools);
            &canonical
        };
        let input = wire::WireInput {
            model: &self.model,
            system: prompt.system,
            stable_system: prompt.stable_system(),
            messages: &messages,
            tools: tools
                .as_array()
                .filter(|t| self.wire != wire::Wire::Chat || !t.is_empty())
                .map(Vec::as_slice),
            options: &self.generation,
        };
        let (mut body, binding) = if let Some(source) = source {
            source.encode(self.wire, &input, cancel)?
        } else {
            (wire::encode_runtime(self.wire, &input)?, None)
        };
        let metrics = prompt.finish(self, &mut body)?;
        let mut prepared = self.freeze(body)?;
        prepared.browser_images = binding;
        prepared.prefix_metrics = metrics;
        Ok(prepared)
    }
    async fn request_builder(
        &self,
        endpoint: reqwest::Url,
        accept: &str,
        cancel: &CancellationToken,
    ) -> Result<reqwest::RequestBuilder, ModelError> {
        let mut headers = self.headers.clone();
        headers.insert(
            "content-type",
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        if !headers.contains_key("accept") {
            headers.insert(
                "accept",
                reqwest::header::HeaderValue::from_str(accept)
                    .map_err(|_| ModelError::new("model_header_invalid"))?,
            );
        }
        if self.wire == wire::Wire::Anthropic {
            headers.insert(
                "anthropic-version",
                reqwest::header::HeaderValue::from_static("2023-06-01"),
            );
        }
        let client = self
            .network
            .prepare(&endpoint, cancel)
            .await
            .map_err(|e| ModelError::new(e.0))?
            .builder
            .connect_timeout(Duration::from_secs(15).min(self.deadline))
            .read_timeout(self.deadline)
            .build()
            .map_err(|_| ModelError::new("model_transport_unavailable"))?;
        headers.insert(
            "connection",
            reqwest::header::HeaderValue::from_static("close"),
        );
        self.authentication
            .apply(&mut headers, self.wire, cancel)
            .await?;
        Ok(client.post(endpoint).headers(headers))
    }
}
impl PreparedRequest<'_> {
    pub async fn send(&self, cancel: &CancellationToken) -> Result<ModelTurn, ModelError> {
        self.send_with_deltas(cancel, None, async |_: ModelDelta<'_>| Ok(()))
            .await
    }

    /// Every physical send starts a new request and decoder from these immutable
    /// preflight bytes. Only a validated terminal result exposes tool calls.
    pub async fn send_with_deltas(
        &self,
        cancel: &CancellationToken,
        retry_deadline: Option<tokio::time::Instant>,
        publish: impl std::ops::AsyncFnMut(ModelDelta<'_>) -> Result<(), ModelError>,
    ) -> Result<ModelTurn, ModelError> {
        // Keep transport state out of the ordinary cognition futures that embed
        // this request while handling tool permissions and retries.
        Box::pin(self.send_with_admission(cancel, retry_deadline, || Ok(()), publish)).await
    }

    /// The admission guard lives through the first transport poll. Credential
    /// and compatibility awaits take place before admission on every send.
    pub async fn send_with_admission<G>(
        &self,
        cancel: &CancellationToken,
        retry_deadline: Option<tokio::time::Instant>,
        admit: impl Fn() -> Result<G, ModelError> + Sync,
        publish: impl std::ops::AsyncFnMut(ModelDelta<'_>) -> Result<(), ModelError>,
    ) -> Result<ModelTurn, ModelError> {
        Box::pin(self.send_observed(cancel, retry_deadline, admit, publish, |_, _, _| {})).await
    }

    /// Report the wall-clock start and monotonic duration of an admitted transport.
    pub async fn send_observed<G>(
        &self,
        cancel: &CancellationToken,
        retry_deadline: Option<tokio::time::Instant>,
        admit: impl Fn() -> Result<G, ModelError> + Sync,
        mut publish: impl std::ops::AsyncFnMut(ModelDelta<'_>) -> Result<(), ModelError>,
        observed: impl FnOnce(i64, u64, bool),
    ) -> Result<ModelTurn, ModelError> {
        use ModelFailurePhase::{
            Connect, FirstByte, Headers, MidStream, NoProgress, Publish, Terminal,
        };

        let measurement = std::sync::OnceLock::new();
        let admit = || {
            let host = admit()?;
            let images = self
                .browser_images
                .as_ref()
                .map(|bound| bound.admit())
                .transpose()?;
            if let Some(metrics) = &self.prefix_metrics {
                metrics.record();
            }
            measurement.get_or_init(|| {
                (
                    (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64,
                    std::time::Instant::now(),
                )
            });
            Ok((host, images))
        };
        let model = self.owner;
        let mut stream = Some(stream::Stream::new(model.wire));
        let mut final_observation = None;
        let mut spend_facts = pricing::SpendFacts::default();
        let mut request_identity = None;
        let mut phase = Connect;
        let mut response_metadata = None;
        // Set only when a single HTTP 400 names the other token-limit field.
        let mut adapted_body: Option<Value> = None;
        let read = async {
            let mut outbound = self.bytes.clone();
            let mut param_retried = false;
            request_identity = model.pricing.group_id.as_ref().and_then(|_| {
                let at = time::OffsetDateTime::now_utc()
                    .format(&time::format_description::well_known::Rfc3339)
                    .ok()?;
                Some((uuid::Uuid::new_v4().to_string(), at))
            });
            let mut response = loop {
                phase = Connect;
                let send_request = async {
                    #[cfg(feature = "local-selftest")]
                    {
                        let _guard = admit()?;
                        selftest::response(model, &outbound)
                    }
                    #[cfg(not(feature = "local-selftest"))]
                    {
                        #[cfg(feature = "test-fixtures")]
                        if let Some(respond) = &model.fixture_response {
                            let _guard = admit()?;
                            return Ok(reqwest::Response::from(
                                http::Response::builder()
                                    .header("content-type", "text/event-stream")
                                    .body(respond(&outbound))
                                    .expect("static fixture headers"),
                            ));
                        }
                        match &model.compatibility {
                            Some(adapter) => adapter.send(model, &outbound, cancel, &admit).await,
                            None => {
                                let request = model
                                    .request_builder(
                                        model.endpoint.clone(),
                                        "text/event-stream",
                                        cancel,
                                    )
                                    .await?
                                    .body(outbound.clone());
                                send_admitted(request, &admit).await
                            }
                        }
                    }
                };
                // The replay window controls admission only. Each admitted send gets its own budget.
                // It must not stay armed after a 2xx stream has started.
                let budget = phase_budget(model.deadline, retry_deadline)
                    .map_err(|error| error.at(phase))?;
                notify_phase(RequestPhase::WaitingHeaders);
                let mut response = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(ModelError::new("CANCELLED")),
                    _ = tokio::time::sleep(budget) => {
                        Err(ModelError::new("model_timeout").at(Headers))
                    }
                    result = send_request => result,
                }?;
                let status = response.status().as_u16();
                let retry_after = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|header| header.to_str().ok())
                    .and_then(|raw| retry::retry_after_ms(raw, time::OffsetDateTime::now_utc()));
                response_metadata = Some((status, retry_after));
                phase = Headers;
                if let Some(error) = ModelError::http_access_rejection(status) {
                    return Err(error);
                }
                if status == 407 {
                    return Err(ModelError::new("model_http_rejected"));
                }
                phase = FirstByte;
                if response.status().is_success() {
                    break response;
                }
                // Preserve the admitted response's HTTP diagnosis even when a
                // subsequent replay can no longer be scheduled.
                let budget = model.deadline;
                let read_error = async {
                    let mut body = Vec::new();
                    while let Some(chunk) = response_chunk(&mut response, model.deadline).await? {
                        phase = MidStream;
                        if body.len() + chunk.len() > 64 * 1024 {
                            return Err(ModelError::new("model_error_body_limit"));
                        }
                        body.extend_from_slice(&chunk);
                    }
                    Ok(body)
                };
                let body = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(ModelError::new("CANCELLED")),
                    _ = tokio::time::sleep(budget) => Err(ModelError::new("model_timeout")),
                    result = read_error => result,
                }?;
                if !param_retried
                    && model.wire == wire::Wire::Chat
                    && let Some(next) = wire::adapt_chat_completion_rejection(
                        adapted_body.as_ref().unwrap_or(&self.body),
                        status,
                        &String::from_utf8_lossy(&body),
                    )
                {
                    outbound = bytes::Bytes::from(
                        serde_json::to_vec(&next)
                            .map_err(|_| ModelError::new("model_request_invalid"))?,
                    );
                    adapted_body = Some(next);
                    param_retried = true;
                    continue;
                }
                return Err(if model.is_official_gemini() && status == 429 {
                    ModelError::gemini_429(&body)
                } else {
                    ModelError::http(status, &body)
                });
            };
            if !sse_content_type_allowed(response.headers()) {
                return Err(ModelError::new("model_content_type_invalid").at(Headers));
            }
            // Heartbeats reset the transport idle timer only. Text, reasoning
            // and tool arguments renew the independent progress budget.
            let decoder = stream.as_mut().expect("one request decoder");
            let mut shown = 0;
            let mut shown_thinking = 0;
            let mut reported_tool_intent = false;
            let mut shown_reply = String::new();
            let start = tokio::time::Instant::now();
            let mut last = start;
            let mut emitted = None;
            let mut chars = 0usize;
            let mut progress = 0usize;
            while let Some(chunk) = tokio::time::timeout_at(
                last + model.deadline,
                response_chunk(&mut response, model.deadline),
            )
            .await
            .map_err(|_| ModelError::new("model_timeout").at(NoProgress))??
            {
                phase = MidStream;
                decoder.push(&chunk)?;
                let next = decoder.preview_text().len()
                    + decoder.preview_thinking().len()
                    + usize::from(decoder.has_tool_intent())
                    + decoder.tool_bytes();
                if next > progress {
                    progress = next;
                    last = tokio::time::Instant::now();
                    chars += decoder.preview_text()[shown..].chars().count()
                        + decoder.preview_thinking()[shown_thinking..].chars().count();
                    if emitted.is_none_or(|t| last.duration_since(t) >= Duration::from_millis(600))
                    {
                        notify_phase(RequestPhase::Streaming {
                            chars,
                            elapsed_ms: start.elapsed().as_millis() as u64,
                        });
                        emitted = Some(last);
                    }
                }
                if !reported_tool_intent && decoder.has_tool_intent() {
                    tokio::time::timeout(model.deadline, publish(ModelDelta::ToolIntent))
                        .await
                        .map_err(|_| ModelError::new("model_timeout").at(Publish))??;
                    reported_tool_intent = true;
                }
                let thinking = decoder.preview_thinking();
                if thinking.len() > shown_thinking {
                    tokio::time::timeout(
                        model.deadline,
                        publish(ModelDelta::Thinking(&thinking[shown_thinking..])),
                    )
                    .await
                    .map_err(|_| ModelError::new("model_timeout").at(Publish))??;
                    shown_thinking = thinking.len();
                }
                let text = decoder.preview_text();
                if text.len() > shown {
                    tokio::time::timeout(model.deadline, publish(ModelDelta::Text(&text[shown..])))
                        .await
                        .map_err(|_| ModelError::new("model_timeout").at(Publish))??;
                    shown = text.len();
                }
                if reported_tool_intent {
                    let reply = decoder.reply_draft().unwrap_or_default();
                    if reply != shown_reply {
                        tokio::time::timeout(
                            model.deadline,
                            publish(ModelDelta::ReplyDraft(&reply)),
                        )
                        .await
                        .map_err(|_| ModelError::new("model_timeout").at(Publish))??;
                        shown_reply = reply;
                    }
                }
                if decoder.terminal() {
                    phase = Terminal;
                    break;
                }
            }
            final_observation = decoder.observed_usage();
            spend_facts = decoder.spend_facts(adapted_body.as_ref().unwrap_or(&self.body));
            let mut turn = stream
                .take()
                .expect("one request decoder")
                .finish(self.fingerprint.clone())?;
            if let Some(c) = &mut turn.continuation {
                c.binding = model.binding.clone();
                c.text = turn.content.clone();
            }
            Ok(turn)
        };
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(ModelError::new("CANCELLED")),
            // Keep the streaming reader off the enclosing conversation future's stack.
            result = Box::pin(read) => result,
        };
        if let Some((started_at, clock)) = measurement.get() {
            observed(
                *started_at,
                clock.elapsed().as_millis() as u64,
                result.is_err(),
            );
        }
        let observation =
            final_observation.or_else(|| stream.as_ref().and_then(stream::Stream::observed_usage));
        if let Some(decoder) = &stream {
            spend_facts = decoder.spend_facts(adapted_body.as_ref().unwrap_or(&self.body));
        }
        let request_spend =
            request_identity
                .zip(model.pricing.group_id.as_ref())
                .map(|((id, at), group_id)| {
                    let price = model
                        .pricing
                        .quote(model, observation.as_ref(), &spend_facts, &at);
                    let cost_basis = pricing::RequestPricing::cost_basis(model, price.as_ref());
                    let sent = adapted_body.as_ref().unwrap_or(&self.body);
                    let service_tier = sent["service_tier"].as_str().map(str::to_owned);
                    Arc::new(peer_protocol::RequestSpend {
                        fast_mode: (sent["speed"] == "fast"
                            || service_tier.as_deref() == Some("priority"))
                        .then_some(true),
                        service_tier,
                        id,
                        at,
                        group_id: group_id.clone(),
                        model: model.model.clone(),
                        model_version: spend_facts.model_version,
                        raw_prompt_tokens: spend_facts.raw_prompt_tokens,
                        usage: observation.clone(),
                        estimated_cost_usd: price
                            .as_ref()
                            .filter(|p| p.currency == "USD")
                            .map(|p| p.amount),
                        estimated_cost: price.as_ref().map(|p| p.amount),
                        pricing_source: price.as_ref().map(|p| p.source.to_owned()),
                        catalog_version: price
                            .as_ref()
                            .and_then(|p| p.catalog_version)
                            .map(str::to_owned),
                        currency: price.map(|p| p.currency),
                        cost_basis: Some(cost_basis),
                    })
                });
        result
            .map(|mut turn| {
                turn.request_spend = request_spend.clone();
                turn
            })
            .map_err(|error| {
                let error = if matches!(error.code, "model_timeout" | "model_stream_interrupted") {
                    stream
                        .as_ref()
                        .and_then(stream::Stream::terminal_stop_error)
                        .unwrap_or(error)
                } else {
                    error
                }
                .at(phase);
                let error = match response_metadata {
                    Some((status, delay)) => error.response(status, delay),
                    None => error,
                };
                error.observed(self.fingerprint.clone(), observation, request_spend)
            })
    }
}
/// Per-attempt budget for an admitted send.
/// An already elapsed replay deadline fails immediately instead of starting I/O.
fn phase_budget(
    deadline: Duration,
    retry_deadline: Option<tokio::time::Instant>,
) -> Result<Duration, ModelError> {
    let Some(limit) = retry_deadline else {
        return Ok(deadline);
    };
    let now = tokio::time::Instant::now();
    if now >= limit {
        return Err(ModelError::new("model_timeout"));
    }
    Ok(deadline)
}

async fn response_chunk(
    response: &mut reqwest::Response,
    timeout: Duration,
) -> Result<Option<bytes::Bytes>, ModelError> {
    tokio::time::timeout(timeout, response.chunk())
        .await
        .map_err(|_| ModelError::new("model_timeout"))?
        .map_err(|e| {
            ModelError::new(if e.is_timeout() {
                "model_timeout"
            } else {
                "model_stream_interrupted"
            })
        })
}
fn sse_content_type_allowed(headers: &reqwest::header::HeaderMap) -> bool {
    let Some(raw) = headers.get(reqwest::header::CONTENT_TYPE) else {
        return true;
    };
    let Ok(value) = raw.to_str() else {
        return false;
    };
    matches!(
        value
            .split(';')
            .next()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref(),
        Some("text/event-stream" | "text/plain" | "application/octet-stream" | "")
    )
}

fn decode(bytes: &[u8], max: usize) -> Result<Value, ModelError> {
    decode_json_bounded(
        bytes,
        JsonLimits {
            bytes: max,
            nodes: 16384,
            depth: 32,
            string_bytes: max,
        },
    )
    .map(|v| v.value)
    .map_err(|_| ModelError::new("model_payload_invalid"))
}

async fn send_admitted<G>(
    request: reqwest::RequestBuilder,
    admit: &(impl Fn() -> Result<G, ModelError> + Sync),
) -> Result<reqwest::Response, ModelError> {
    let mut first = true;
    let mut send = std::pin::pin!(request.send());
    std::future::poll_fn(|cx| {
        let _guard = if std::mem::take(&mut first) {
            Some(admit()?)
        } else {
            None
        };
        std::future::Future::poll(send.as_mut(), cx).map_err(ModelError::request_failed)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sse_content_type_check_allows_missing_and_sse_proxies_only() {
        let empty = reqwest::header::HeaderMap::new();
        assert!(sse_content_type_allowed(&empty));

        for ok in [
            "text/event-stream",
            "text/event-stream; charset=utf-8",
            "TEXT/EVENT-STREAM",
            "text/plain;charset=UTF-8",
            "application/octet-stream",
        ] {
            let mut h = reqwest::header::HeaderMap::new();
            h.insert(reqwest::header::CONTENT_TYPE, ok.parse().unwrap());
            assert!(sse_content_type_allowed(&h), "expected allowed: {ok}");
        }

        for bad in ["text/html", "application/json", "application/xml"] {
            let mut h = reqwest::header::HeaderMap::new();
            h.insert(reqwest::header::CONTENT_TYPE, bad.parse().unwrap());
            assert!(!sse_content_type_allowed(&h), "expected rejected: {bad}");
        }
    }

    #[test]
    fn canonical_lowering_matches_actual_openai_compatible_encoder() {
        let f: Value = serde_json::from_str(include_str!(
            "../../../packages/protocol/contracts/native-cli/native-context-wire.json"
        ))
        .unwrap();
        for c in f["wireCases"].as_array().unwrap() {
            assert_eq!(
                wire::encode_runtime(
                    wire::Wire::Chat,
                    &wire::WireInput {
                        model: "model",
                        system: c["context"].as_str().unwrap(),
                        stable_system: None,
                        messages: &continuation::lower(&c["history"]).unwrap(),
                        tools: c["tools"]
                            .as_array()
                            .filter(|t| !t.is_empty())
                            .map(Vec::as_slice),
                        options: &wire::GenerationOptions::default(),
                    }
                )
                .unwrap(),
                c["expected"],
                "{}",
                c["name"]
            );
        }
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(
    tag = "phase",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum RequestPhase {
    WaitingHeaders,
    RetryingBackoff {
        attempt: u32,
        delay_ms: u64,
        timeout: bool,
    },
    Streaming {
        chars: usize,
        elapsed_ms: u64,
    },
    ExecutingTool,
    Settling,
}
tokio::task_local! {
    /// Installed only by the isolated worker for its own execution lifetime.
    pub static REQUEST_PHASE: Box<dyn Fn(RequestPhase) + Send + Sync>;
}
pub fn notify_phase(phase: RequestPhase) {
    let _ = REQUEST_PHASE.try_with(|notify| notify(phase));
}
