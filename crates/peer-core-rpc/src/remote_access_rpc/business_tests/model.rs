use super::*;
use crate::{ModelLoader, ResolvedTurnModel};
use peer_runtime::model::{
    ModelConfig, NativeModel,
    wire::{ChatDialect, GenerationOptions, Wire},
};
use std::io::ErrorKind;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::Notify,
};

pub(super) const LIVE_DELTA: &str = "Working from the approved tool result";

pub(super) struct FixtureModel {
    pub loader: ModelLoader,
    pub disconnected: Arc<Notify>,
    task: JoinHandle<()>,
}

impl Drop for FixtureModel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FixtureModel {
    pub(super) async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let loader: ModelLoader = Arc::new(move |_, _, effort, _, _| {
            let endpoint = endpoint.clone();
            Box::pin(async move {
                let effort = effort.unwrap_or_else(|| "default".into());
                let model = NativeModel::new(
                    ModelConfig {
                        endpoint,
                        model: "test".into(),
                        provider: "openai".into(),
                        wire: Wire::Chat,
                        generation: GenerationOptions {
                            effort: effort.clone(),
                            chat_dialect: ChatDialect::Environment,
                            ..Default::default()
                        },
                    },
                    None,
                    Duration::from_secs(15),
                )
                .map_err(|error| RpcError::internal_error(error.code))?;
                Ok(ResolvedTurnModel {
                    provider_id: "fixture-openai".into(),
                    effort,
                    model,
                })
            })
        });
        let disconnected = Arc::new(Notify::new());
        let on_disconnect = disconnected.clone();
        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (socket, _) = accepted.unwrap();
                        let on_disconnect = on_disconnect.clone();
                        connections.spawn(async move {
                            let mut socket = BufReader::new(socket);
                            let mut length = 0;
                            loop {
                                let mut header = String::new();
                                if socket.read_line(&mut header).await.unwrap_or_default() == 0 {
                                    return;
                                }
                                if header == "\r\n" {
                                    break;
                                }
                                if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                                    length = value.trim().parse().unwrap();
                                }
                            }
                            let mut body = vec![0;length];
                            socket.read_exact(&mut body).await.unwrap();
                            let request: Value = serde_json::from_slice(&body).unwrap();
                            let messages = request["messages"].as_array().unwrap();
                            if messages.iter().any(|row| row["role"] == "tool") {
                                let packet = json!({"id":"fixture-live","choices":[{
                                    "index":0,"delta":{"role":"assistant","content":LIVE_DELTA},"finish_reason":null
                                }]});
                                let body = format!("data: {packet}\n\n");
                                let response = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n",
                                    body.len(),
                                );
                                socket.write_all(response.as_bytes()).await.unwrap();
                                let mut buffer = [0;1];
                                let closed = socket.read(&mut buffer).await;
                                if matches!(closed, Ok(0)) || closed.is_err_and(|error| {
                                    matches!(error.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted)
                                }) {
                                    on_disconnect.notify_one();
                                }
                                return;
                            }
                            let packet = json!({"id":"fixture-write","choices":[{
                                "index":0,"delta":{"role":"assistant","tool_calls":[{
                                "index":0,"id":"d3-write","type":"function","function":{
                                    "name":"write_file",
                                    "arguments":json!({"path":"d3-approved.txt","content":"fixture-write-result"}).to_string()
                                }}]},"finish_reason":null
                            }]});
                            let end = json!({"id":"fixture-write","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]});
                            let body = format!("data: {packet}\n\ndata: {end}\n\ndata: [DONE]\n\n");
                            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                            let _ = socket.write_all(response.as_bytes()).await;
                            let _ = socket.shutdown().await;
                        });
                    }
                    _ = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        });
        Self {
            loader,
            disconnected,
            task,
        }
    }
}
