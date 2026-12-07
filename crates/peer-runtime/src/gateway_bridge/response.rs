use super::{
    Endpoint, GatewayAuditEvent, GatewayAuditKind, GatewayObserver, Lease, REQUEST_ID_HEADER,
    Route,
    loopback::{HttpBody, HttpResponse, body, json},
    usage::ProviderUsage,
};
use bytes::Bytes;
use http::{HeaderValue, Response, StatusCode, header};
use http_body_util::BodyExt;
use hyper::body::{Body, Frame};
use serde_json::{Value, json};
use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::sync::mpsc;
use zeroize::Zeroizing;

const JSON_LIMIT: usize = 32 * 1024 * 1024;
const EVENT_LIMIT: usize = 2 * 1024 * 1024;

fn raw_contains_key(bytes: &[u8], key: &str) -> bool {
    bytes
        .windows(key.len())
        .any(|window| window == key.as_bytes())
}

fn json_contains_key(value: &Value, key: &str) -> bool {
    match value {
        Value::String(text) => text.contains(key),
        Value::Array(entries) => entries.iter().any(|value| json_contains_key(value, key)),
        Value::Object(entries) => entries
            .iter()
            .any(|(name, value)| name.contains(key) || json_contains_key(value, key)),
        _ => false,
    }
}

fn failure(observer: &dyn GatewayObserver, lease: &Lease, kind: GatewayAuditKind) -> HttpResponse {
    audit(observer, lease, kind);
    json(
        StatusCode::BAD_GATEWAY,
        json!({"error":{"type":kind,"message":"Upstream response unavailable"}}),
    )
}

fn audit(observer: &dyn GatewayObserver, lease: &Lease, kind: GatewayAuditKind) {
    observer.audit(GatewayAuditEvent {
        kind,
        identity: Some(&lease.spec.identity),
    });
}

fn response(
    status: StatusCode,
    content_type: &'static str,
    id: &str,
    body: HttpBody,
) -> HttpResponse {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        REQUEST_ID_HEADER,
        HeaderValue::from_str(id).expect("generated request id"),
    );
    response
}

pub(super) async fn relay(
    observer: Arc<dyn GatewayObserver>,
    lease: Arc<Lease>,
    endpoint: Endpoint,
    model: Option<String>,
    mut upstream: reqwest::Response,
    key: Zeroizing<String>,
) -> HttpResponse {
    use GatewayAuditKind::*;
    let id = uuid::Uuid::new_v4().to_string();
    let status = upstream.status();
    let event_stream = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|value| value.split(';').next() == Some("text/event-stream"));
    if let (true, Endpoint::Inference(route), Some(model)) = (event_stream, &endpoint, &model) {
        let (sender, receiver) = mpsc::channel(4);
        let mut relay = SseRelay {
            observer,
            lease: lease.clone(),
            route: *route,
            model: model.clone(),
            request_id: id.clone(),
            key,
            usage: Some(ProviderUsage::default()),
        };
        tokio::spawn(async move {
            let lease = relay.lease.clone();
            let result = tokio::select! {
                biased;
                _ = lease.inactive() => Err(RevokedOrExpired),
                _ = sender.closed() => return,
                result = relay.forward(upstream, &sender) => result,
            };
            if let Err(kind) = result {
                audit(relay.observer.as_ref(), &lease, kind);
                // No upstream bytes are introduced into a stream error.
                let _ = sender
                    .send(Err(io::Error::other("model gateway stream interrupted")))
                    .await;
            }
        });
        return response(
            status,
            "text/event-stream",
            &id,
            SseBody { receiver, lease }.boxed_unsync(),
        );
    }

    let mut bytes = Vec::new();
    loop {
        match upstream.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= JSON_LIMIT - bytes.len() => {
                bytes.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            _ => return failure(observer.as_ref(), &lease, UpstreamFailure),
        }
    }
    if raw_contains_key(&bytes, &key) {
        return failure(observer.as_ref(), &lease, UpstreamSecretBlocked);
    }
    let Ok(mut value) = serde_json::from_slice::<Value>(&bytes) else {
        return failure(observer.as_ref(), &lease, UpstreamFailure);
    };
    if json_contains_key(&value, &key) {
        return failure(observer.as_ref(), &lease, UpstreamSecretBlocked);
    }
    let content = match (endpoint, model) {
        (Endpoint::Inference(route), Some(model)) => {
            let mut usage = ProviderUsage::default();
            usage.observe(route, &value);
            let cost = usage.provider_cost();
            if let Some(event) = usage.event(route, &lease.spec.identity, &model, &id) {
                observer.usage_with_provider_cost(event, cost);
            }
            bytes
        }
        (Endpoint::Models, _) => {
            let Some(entries) = value["data"].as_array_mut() else {
                return failure(observer.as_ref(), &lease, UpstreamFailure);
            };
            entries.retain(|entry| {
                entry["id"]
                    .as_str()
                    .is_some_and(|id| lease.spec.allowed_models.contains(id))
            });
            value.to_string().into_bytes()
        }
        _ => return failure(observer.as_ref(), &lease, UpstreamFailure),
    };
    response(status, "application/json", &id, body(content))
}

struct SseBody {
    receiver: mpsc::Receiver<Result<Bytes, io::Error>>,
    lease: Arc<Lease>,
}

impl Body for SseBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        if !self.lease.active() {
            return Poll::Ready(Some(Err(io::Error::other("model gateway scope ended"))));
        }
        self.receiver
            .poll_recv(cx)
            .map(|item| item.map(|result| result.map(Frame::data)))
    }
}

struct SseRelay {
    observer: Arc<dyn GatewayObserver>,
    lease: Arc<Lease>,
    route: Route,
    model: String,
    request_id: String,
    key: Zeroizing<String>,
    usage: Option<ProviderUsage>,
}

impl SseRelay {
    async fn forward(
        &mut self,
        mut upstream: reqwest::Response,
        sender: &mpsc::Sender<Result<Bytes, io::Error>>,
    ) -> Result<(), GatewayAuditKind> {
        use GatewayAuditKind::UpstreamFailure;
        let mut event = Vec::new();
        let mut line_start = 0;
        while let Some(chunk) = upstream.chunk().await.map_err(|_| UpstreamFailure)? {
            for line in chunk.split_inclusive(|byte| *byte == b'\n') {
                if line.len() > EVENT_LIMIT - event.len() {
                    return Err(UpstreamFailure);
                }
                event.extend_from_slice(line);
                if line.last() != Some(&b'\n') {
                    continue;
                }
                let blank = matches!(&event[line_start..], b"\n" | b"\r\n");
                line_start = event.len();
                if blank {
                    self.inspect(&event)?;
                    if sender
                        .send(Ok(Bytes::from(std::mem::take(&mut event))))
                        .await
                        .is_err()
                    {
                        return Ok(());
                    }
                    line_start = 0;
                }
            }
        }
        if !event.is_empty() {
            self.inspect(&event)?;
            let _ = sender.send(Ok(event.into())).await;
        }
        self.settle();
        Ok(())
    }

    fn inspect(&mut self, frame: &[u8]) -> Result<(), GatewayAuditKind> {
        use GatewayAuditKind::{UpstreamFailure, UpstreamSecretBlocked};
        if raw_contains_key(frame, &self.key) {
            return Err(UpstreamSecretBlocked);
        }
        let text = std::str::from_utf8(frame).map_err(|_| UpstreamFailure)?;
        let data = text
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(|line| line.strip_prefix(' ').unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n");
        if data.is_empty() {
            return Ok(());
        }
        if data == "[DONE]" {
            self.settle();
            return Ok(());
        }
        let value: Value = serde_json::from_str(&data).map_err(|_| UpstreamFailure)?;
        if json_contains_key(&value, &self.key) {
            return Err(UpstreamSecretBlocked);
        }
        if let Some(usage) = self.usage.as_mut() {
            usage.observe(self.route, &value);
        }
        let terminal = match self.route {
            Route::Chat => {
                value["usage"].is_object() && value["choices"].as_array().is_some_and(Vec::is_empty)
            }
            Route::Responses => matches!(
                value["type"].as_str(),
                Some("response.completed" | "response.incomplete")
            ),
            Route::Messages => value["type"] == "message_stop",
        };
        if terminal {
            self.settle();
        }
        Ok(())
    }

    fn settle(&mut self) {
        let Some(usage) = self.usage.take() else {
            return;
        };
        let cost = usage.provider_cost();
        if let Some(event) = usage.event(
            self.route,
            &self.lease.spec.identity,
            &self.model,
            &self.request_id,
        ) {
            self.observer.usage_with_provider_cost(event, cost);
        }
    }
}
