//! Controlled read-only local Ollama loopback probe (`classic.llm.local.probe`, Item #758).
//!
//! Security boundary (ADR 37 Item #758 revision):
//! - Hardcodes `http://127.0.0.1:11434/api/tags` (never accepts arbitrary client URLs — zero SSRF).
//! - Forces `no_proxy()` and disables redirects so OS/corporate HTTP proxies never forward loopback traffic.
//! - Enforces 400ms connect / 800ms total timeout and a 256 KiB response ceiling.
//! - Never writes placeholder secrets to OS Keychain.

use crate::CancellationToken;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalOllamaModel {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameter_size: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalOllamaProbe {
    pub reachable: bool,
    pub endpoint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<LocalOllamaModel>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

const OLLAMA_TAGS_URL: &str = "http://127.0.0.1:11434/api/tags";
pub const OLLAMA_OPENAI_ENDPOINT: &str = "http://127.0.0.1:11434/v1";
const CONNECT_TIMEOUT: Duration = Duration::from_millis(400);
const TOTAL_TIMEOUT: Duration = Duration::from_millis(800);
const MAX_TAGS_BYTES: usize = 256 * 1024;
const MAX_MODELS: usize = 24;

fn is_non_chat_ollama_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    [
        "embed",
        "bge-",
        "nomic-embed",
        "mxbai-embed",
        "snowflake-arctic-embed",
        "all-minilm",
        "rerank",
        "whisper",
        "tts",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn chat_model_priority(id: &str) -> u8 {
    let lower = id.to_ascii_lowercase();
    if lower.contains("coder") {
        0
    } else if lower.contains("qwen") {
        1
    } else if lower.contains("deepseek") {
        2
    } else if lower.contains("llama") {
        3
    } else {
        4
    }
}

fn parse_tags_payload(bytes: &[u8]) -> Result<Vec<LocalOllamaModel>, &'static str> {
    let parsed: Value = serde_json::from_slice(bytes).map_err(|_| "invalid_response")?;
    let Some(list) = parsed.get("models").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut models: Vec<LocalOllamaModel> = list
        .iter()
        .filter_map(|row| {
            let name = row
                .get("name")
                .or_else(|| row.get("model"))
                .and_then(Value::as_str)?
                .trim();
            if name.is_empty() || is_non_chat_ollama_model(name) {
                return None;
            }
            let size_bytes = row.get("size").and_then(Value::as_u64);
            let parameter_size = row
                .get("details")
                .and_then(|d| d.get("parameter_size"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let label = match parameter_size.as_deref() {
                Some(param) => format!("{name} ({param})"),
                None => name.to_owned(),
            };
            Some(LocalOllamaModel {
                id: name.to_owned(),
                label,
                size_bytes,
                parameter_size,
            })
        })
        .collect();
    models.sort_by(|a, b| {
        chat_model_priority(&a.id)
            .cmp(&chat_model_priority(&b.id))
            .then_with(|| b.size_bytes.unwrap_or(0).cmp(&a.size_bytes.unwrap_or(0)))
            .then_with(|| a.id.cmp(&b.id))
    });
    models.truncate(MAX_MODELS);
    Ok(models)
}

async fn probe_tags_url(
    tags_url: &str,
    openai_endpoint: &str,
    cancel: &CancellationToken,
) -> LocalOllamaProbe {
    let client = match reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(TOTAL_TIMEOUT)
        .build()
    {
        Ok(c) => c,
        Err(_) => {
            return LocalOllamaProbe {
                reachable: false,
                endpoint: openai_endpoint.to_owned(),
                models: Some(Vec::new()),
                error_code: Some("client_unavailable".to_owned()),
            };
        }
    };

    let fetch = async {
        let mut resp = client.get(tags_url).send().await.map_err(|e| {
            if e.is_timeout() {
                "timeout"
            } else {
                "not_running"
            }
        })?;
        if !resp.status().is_success() {
            return Err("unexpected_status");
        }
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|_| "read_failed")? {
            if buf.len().saturating_add(chunk.len()) > MAX_TAGS_BYTES {
                return Err("response_too_large");
            }
            buf.extend_from_slice(&chunk);
        }
        parse_tags_payload(&buf)
    };

    let outcome = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("cancelled"),
        res = fetch => res,
    };

    match outcome {
        Ok(models) => LocalOllamaProbe {
            reachable: true,
            endpoint: openai_endpoint.to_owned(),
            models: Some(models),
            error_code: None,
        },
        Err(code) => LocalOllamaProbe {
            reachable: false,
            endpoint: openai_endpoint.to_owned(),
            models: Some(Vec::new()),
            error_code: Some(code.to_owned()),
        },
    }
}

/// Probes the local Ollama daemon on `http://127.0.0.1:11434/api/tags`.
pub async fn probe_local_ollama(cancel: &CancellationToken) -> LocalOllamaProbe {
    probe_tags_url(OLLAMA_TAGS_URL, OLLAMA_OPENAI_ENDPOINT, cancel).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_config::catalog_data::is_local_no_auth_channel;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn loopback_probe_and_no_auth_rules() {
        assert!(is_local_no_auth_channel("ollama", None));
        assert!(is_local_no_auth_channel(
            "ollama",
            Some("http://127.0.0.1:11434/v1")
        ));
        assert!(is_local_no_auth_channel(
            "ollama",
            Some("http://localhost:11434/v1")
        ));
        assert!(is_local_no_auth_channel(
            "ollama",
            Some("http://[::1]:11434/v1")
        ));
        // Non-loopback URLs or other channels MUST still require API keys.
        assert!(!is_local_no_auth_channel(
            "ollama",
            Some("https://ollama.example.com/v1")
        ));
        assert!(!is_local_no_auth_channel(
            "openai-compatible",
            Some("http://127.0.0.1:11434/v1")
        ));

        // Verify model_catalog::project admits loopback ollama without apiKeyConfigured
        // and rejects remote ollama without apiKeyConfigured.
        let cfg = json!({
            "version": 2,
            "channels": [
                {
                    "id": "ch-local",
                    "channelId": "ollama",
                    "provider": "openai",
                    "authMethod": "api_key",
                    "baseUrl": "http://127.0.0.1:11434/v1",
                    "apiKeyConfigured": false
                },
                {
                    "id": "ch-remote",
                    "channelId": "ollama",
                    "provider": "openai",
                    "authMethod": "api_key",
                    "baseUrl": "https://remote.example.com/v1",
                    "apiKeyConfigured": false
                }
            ],
            "models": [
                {
                    "id": "m-local",
                    "groupId": "ch-local",
                    "name": "Local Ollama",
                    "model": "qwen3-coder:30b",
                    "enabled": true
                },
                {
                    "id": "m-remote",
                    "groupId": "ch-remote",
                    "name": "Remote Ollama",
                    "model": "qwen3-coder:30b",
                    "enabled": true
                }
            ]
        });
        let entries = crate::model_catalog::project(&cfg).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].provider_id, "ch-local");
        assert_eq!(entries[0].model_id, "qwen3-coder:30b");

        // Verify mock local Ollama /api/tags HTTP probe filters embeddings and prioritizes coder models.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = [0u8; 512];
            let _ = sock.read(&mut req).await;
            let body = json!({
                "models": [
                    { "name": "nomic-embed-text:latest", "size": 274_000_000u64 },
                    { "name": "llama3.3:8b", "size": 4_900_000_000u64, "details": { "parameter_size": "8B" } },
                    { "name": "qwen3-coder:30b", "size": 18_500_000_000u64, "details": { "parameter_size": "30B" } }
                ]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        let cancel = CancellationToken::new();
        let res = probe_tags_url(
            &format!("http://{addr}/api/tags"),
            &format!("http://{addr}/v1"),
            &cancel,
        )
        .await;
        server.await.unwrap();
        assert!(res.reachable);
        let models = res.models.unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "qwen3-coder:30b");
        assert_eq!(models[0].parameter_size.as_deref(), Some("30B"));
        assert_eq!(models[1].id, "llama3.3:8b");
    }
}
