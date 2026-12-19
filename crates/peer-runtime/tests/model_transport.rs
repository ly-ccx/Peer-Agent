use peer_runtime::{
    CancellationToken,
    model::{
        LiveHistory, ModelConfig, ModelDelta, ModelFailurePhase, NativeModel,
        wire::{GenerationOptions, Wire},
    },
};
use serde_json::json;
use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};

type SocketOutcome = tokio::sync::oneshot::Receiver<io::Result<()>>;

fn observe_peer_disconnect(socket: &mut TcpStream) -> io::Result<()> {
    let mut byte = [0];
    loop {
        match socket.read(&mut byte) {
            Ok(0) => return Ok(()),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected request bytes after the body",
                ));
            }
            // Dropping a response can end TCP with a reset instead of EOF.
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

fn server(
    response: Option<String>,
) -> (
    String,
    SocketOutcome,
    std::thread::JoinHandle<()>,
    tokio::sync::oneshot::Receiver<Vec<u8>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/chat/completions", listener.local_addr().unwrap());
    let (send, recv) = tokio::sync::oneshot::channel();
    let (capture, captured) = tokio::sync::oneshot::channel();
    let thread = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut header = Vec::new();
        let mut b = [0];
        while !header.ends_with(b"\r\n\r\n") {
            socket.read_exact(&mut b).unwrap();
            header.push(b[0]);
            assert!(header.len() < 16384)
        }
        let header = String::from_utf8(header).unwrap();
        let n = header
            .lines()
            .find_map(|l| {
                l.to_lowercase()
                    .strip_prefix("content-length:")
                    .map(|s| s.trim().parse::<usize>().unwrap())
            })
            .unwrap();
        assert!(n < 32768);
        let mut body = vec![0; n];
        socket.read_exact(&mut body).unwrap();
        let _ = capture.send(body);
        let outcome = if let Some(response) = response {
            socket.write_all(response.as_bytes()).unwrap();
            Ok(())
        } else {
            observe_peer_disconnect(&mut socket)
        };
        let _ = send.send(outcome);
    });
    (endpoint, recv, thread, captured)
}
#[tokio::test]
async fn native_http_timeout_and_cancellation_close_the_actual_connection() {
    for cancel_request in [false, true] {
        let (url, closed, thread, request) = server(None);
        let cancel = CancellationToken::new();
        let model = NativeModel::new(
            ModelConfig {
                endpoint: url,
                model: "model".into(),
                provider: "openai".into(),
                wire: Wire::Chat,
                generation: GenerationOptions::default(),
            },
            None,
            if cancel_request {
                Duration::from_secs(2)
            } else {
                Duration::from_millis(800)
            },
        )
        .unwrap();
        let cancellation = cancel_request.then(|| {
            let signal = cancel.clone();
            tokio::spawn(async move {
                request
                    .await
                    .expect("provider must receive the request before cancellation");
                signal.cancel();
            })
        });
        let error = match model
            .turn(
                "context",
                &json!({"messages":[{"role":"user","content":"test"}]}),
                &json!([]),
                &cancel,
            )
            .await
        {
            Err(error) => error,
            Ok(_) => panic!("stalled HTTP must not succeed"),
        };
        assert_eq!(
            error.code,
            if cancel_request {
                "CANCELLED"
            } else {
                "model_timeout"
            }
        );
        if let Some(cancellation) = cancellation {
            cancellation.await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(3), closed)
            .await
            .unwrap()
            .unwrap()
            .expect("cancelled transport must release its socket");
        thread.join().unwrap();
    }
}
#[tokio::test]
async fn provider_rejections_and_truncated_tool_streams_remain_errors() {
    for (response, code) in [
        (
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_owned(),
            "model_auth_rejected",
        ),
        (
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {}\n\n",
                json!({"choices":[{"index":0,"delta":{"content":"partial"},"finish_reason":null}]})
            ),
            "model_stream_incomplete",
        ),
    ] {
        let (url, _, thread, _) = server(Some(response));
        let model = NativeModel::new(
            ModelConfig {
                endpoint: url,
                model: "model".into(),
                provider: "openai".into(),
                wire: Wire::Chat,
                generation: GenerationOptions::default(),
            },
            None,
            Duration::from_secs(2),
        )
        .unwrap();
        let r = model
            .turn(
                "context",
                &json!({"messages":[]}),
                &json!([]),
                &CancellationToken::new(),
            )
            .await;
        assert!(r.is_err_and(|e| e.code == code));
        thread.join().unwrap();
    }
}
#[tokio::test]
async fn terminal_error_observation_binds_usage_to_the_actual_sent_bytes() {
    use sha2::{Digest, Sha256};
    let body = "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":4}}\n\ndata: [DONE]\n\n";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (url, _, thread, captured) = server(Some(response));
    let model = NativeModel::new(
        ModelConfig {
            endpoint: url,
            model: "model".into(),
            provider: "openai".into(),
            wire: Wire::Chat,
            generation: GenerationOptions::default(),
        },
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    let error = match model
        .turn(
            "context",
            &json!({"messages":[{"role":"user","content":"same immutable request"}]}),
            &json!([]),
            &CancellationToken::new(),
        )
        .await
    {
        Err(e) => e,
        Ok(_) => panic!("empty response cannot succeed"),
    };
    assert_eq!(error.code, "model_empty_response");
    let observation = error.observation.unwrap();
    assert_eq!(observation.usage.unwrap().total_tokens, 16);
    assert_eq!(
        observation.request_fingerprint,
        format!("{:x}", Sha256::digest(captured.await.unwrap()))
    );
    thread.join().unwrap();
}

fn streaming_server(
    chunks: Vec<(Duration, String)>,
    stall_after_chunks: bool,
) -> (String, SocketOutcome, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/chat/completions", listener.local_addr().unwrap());
    let (send, recv) = tokio::sync::oneshot::channel();
    let thread = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        // Deliver small SSE frames independently of TCP delayed ACKs.
        socket.set_nodelay(true).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut header = Vec::new();
        let mut b = [0];
        while !header.ends_with(b"\r\n\r\n") {
            socket.read_exact(&mut b).unwrap();
            header.push(b[0]);
            assert!(header.len() < 16384);
        }
        let header = String::from_utf8(header).unwrap();
        let n = header
            .lines()
            .find_map(|l| {
                l.to_lowercase()
                    .strip_prefix("content-length:")
                    .map(|s| s.trim().parse::<usize>().unwrap())
            })
            .unwrap();
        let mut body = vec![0; n];
        socket.read_exact(&mut body).unwrap();
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        socket.flush().unwrap();
        for (delay, chunk) in chunks {
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            if let Err(error) = socket
                .write_all(chunk.as_bytes())
                .and_then(|()| socket.flush())
            {
                let _ = send.send(Err(error));
                return;
            }
        }
        let outcome = if stall_after_chunks {
            observe_peer_disconnect(&mut socket)
        } else {
            Ok(())
        };
        let _ = send.send(outcome);
    });
    (endpoint, recv, thread)
}

#[tokio::test]
async fn active_streaming_survives_past_single_wait_inactivity_deadline() {
    let frame_interval = Duration::from_millis(125);
    let inactivity_deadline = Duration::from_millis(800);
    // Content alone spans one deadline, with room for runner pauses between writes.
    let parts = [
        "hello ", "from ", "a ", "long ", "and ", "active ", "stream",
    ];
    let mut frames: Vec<_> = parts
        .iter()
        .enumerate()
        .map(|(index, content)| {
            let finish = (index + 1 == parts.len()).then_some("stop");
            let chunk =
                json!({"choices":[{"index":0,"delta":{"content":content},"finish_reason":finish}]});
            (frame_interval, format!("data: {chunk}\n\n"))
        })
        .collect();
    frames.push((frame_interval, "data: [DONE]\n\n".to_owned()));
    let (url, done, thread) = streaming_server(frames, false);
    let model = NativeModel::new(
        ModelConfig {
            endpoint: url,
            model: "model".into(),
            provider: "openai".into(),
            wire: Wire::Chat,
            generation: GenerationOptions::default(),
        },
        None,
        inactivity_deadline,
    )
    .unwrap();
    let started = std::time::Instant::now();
    let turn = model
        .turn(
            "context",
            &json!({"messages":[{"role":"user","content":"stream slowly"}]}),
            &json!([]),
            &CancellationToken::new(),
        )
        .await
        .expect("actively streaming response must not be killed by wall-clock cutoff");
    assert_eq!(turn.content, "hello from a long and active stream");
    let total_elapsed = started.elapsed();
    assert!(
        total_elapsed > inactivity_deadline,
        "stream lasted {total_elapsed:?}"
    );
    tokio::time::timeout(Duration::from_secs(3), done)
        .await
        .unwrap()
        .unwrap()
        .expect("the provider must send every scheduled SSE frame");
    thread.join().unwrap();
}

#[tokio::test]
async fn mid_stream_stall_exceeding_inactivity_deadline_fails_with_model_timeout_and_closes_socket()
{
    let (url, closed, thread) = streaming_server(
        vec![(
            Duration::ZERO,
            format!(
                "data: {}\n\n",
                json!({"choices":[{"index":0,"delta":{"content":"partial"},"finish_reason":null}]})
            ),
        )],
        true,
    );
    let model = NativeModel::new(
        ModelConfig {
            endpoint: url,
            model: "model".into(),
            provider: "openai".into(),
            wire: Wire::Chat,
            generation: GenerationOptions::default(),
        },
        None,
        Duration::from_millis(800),
    )
    .unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut emitted = String::new();
    let error = match model
        .turn_with_materialized_history_and_deltas(
            home.path(),
            "stall-stream",
            "context",
            &json!({"messages":[{"role":"user","content":"stall mid stream"}]}),
            &json!([]),
            &LiveHistory::default(),
            &CancellationToken::new(),
            async |delta| {
                if let ModelDelta::Text(text) = delta {
                    emitted.push_str(text);
                }
                Ok(())
            },
        )
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("mid-stream stalled HTTP must not succeed"),
    };
    assert_eq!(
        emitted, "partial",
        "the client must decode the first SSE frame before timing out"
    );
    assert_eq!(error.code, "model_timeout");
    tokio::time::timeout(Duration::from_secs(3), closed)
        .await
        .unwrap()
        .unwrap()
        .expect("stalled stream must release its socket on inactivity timeout");
    thread.join().unwrap();
}

fn http_message(status_line: &str, content_type: &str, body: &str) -> String {
    format!(
        "{status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn chat_text_ok(content: &str) -> String {
    let payload =
        json!({"choices":[{"index":0,"delta":{"content":content},"finish_reason":"stop"}]});
    http_message(
        "HTTP/1.1 200 OK",
        "text/event-stream",
        &format!("data: {payload}\n\ndata: [DONE]\n\n"),
    )
}

fn chat_json_status(status_line: &str, message: &str) -> String {
    let body = json!({"error":{"message":message,"type":"invalid_request_error"}}).to_string();
    http_message(status_line, "application/json", &body)
}

fn scripted_chat(responses: Vec<String>) -> (String, std::sync::mpsc::Receiver<Vec<Vec<u8>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/chat/completions", listener.local_addr().unwrap());
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bodies = Vec::new();
        for response in responses {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut header = Vec::new();
            let mut byte = [0];
            while !header.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).unwrap();
                header.push(byte[0]);
                assert!(header.len() < 65536);
            }
            let header = String::from_utf8(header).unwrap();
            let length = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            let mut body = vec![0; length];
            socket.read_exact(&mut body).unwrap();
            bodies.push(body);
            socket.write_all(response.as_bytes()).unwrap();
        }
        let _ = send.send(bodies);
    });
    (endpoint, recv)
}

fn chat_model(endpoint: String, model: &str) -> NativeModel {
    NativeModel::new(
        ModelConfig {
            endpoint,
            model: model.into(),
            provider: "openai".into(),
            wire: Wire::Chat,
            generation: GenerationOptions {
                max_output_tokens: Some(32.),
                ..GenerationOptions::default()
            },
        },
        None,
        Duration::from_secs(3),
    )
    .unwrap()
}

#[tokio::test]
async fn unknown_model_switches_to_max_completion_tokens_after_one_http_400() {
    let (url, captured) = scripted_chat(vec![
        chat_json_status(
            "HTTP/1.1 400 Bad Request",
            "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.",
        ),
        chat_text_ok("ok"),
    ]);
    let turn = chat_model(url, "future-gateway-model")
        .turn(
            "context",
            &json!({"messages":[{"role":"user","content":"hi"}]}),
            &json!([]),
            &CancellationToken::new(),
        )
        .await
        .expect("the parameter retry must succeed");
    assert_eq!(turn.content, "ok");
    let bodies = captured
        .recv_timeout(Duration::from_secs(5))
        .expect("both requests");
    assert_eq!(bodies.len(), 2);
    let first: serde_json::Value = serde_json::from_slice(&bodies[0]).unwrap();
    let second: serde_json::Value = serde_json::from_slice(&bodies[1]).unwrap();
    assert_eq!(first["max_tokens"], 32);
    assert!(first.get("max_completion_tokens").is_none());
    assert_eq!(second["max_completion_tokens"], 32);
    assert!(second.get("max_tokens").is_none());
}

#[tokio::test]
async fn known_model_falls_back_to_max_tokens_when_the_gateway_rejects_completion_tokens() {
    let (url, captured) = scripted_chat(vec![
        chat_json_status(
            "HTTP/1.1 400 Bad Request",
            "Unsupported parameter: 'max_completion_tokens' is not supported with this model. Use 'max_tokens' instead.",
        ),
        chat_text_ok("legacy"),
    ]);
    let turn = chat_model(url, "gpt-6.2-sol")
        .turn(
            "context",
            &json!({"messages":[{"role":"user","content":"hi"}]}),
            &json!([]),
            &CancellationToken::new(),
        )
        .await
        .expect("the legacy gateway retry must succeed");
    assert_eq!(turn.content, "legacy");
    let bodies = captured
        .recv_timeout(Duration::from_secs(5))
        .expect("both requests");
    let first: serde_json::Value = serde_json::from_slice(&bodies[0]).unwrap();
    let second: serde_json::Value = serde_json::from_slice(&bodies[1]).unwrap();
    assert_eq!(first["max_completion_tokens"], 32);
    assert!(first.get("max_tokens").is_none());
    assert_eq!(second["max_tokens"], 32);
    assert!(second.get("max_completion_tokens").is_none());
}

#[tokio::test]
async fn http_500_does_not_retry_a_token_field_mismatch() {
    let (url, captured) = scripted_chat(vec![chat_json_status(
        "HTTP/1.1 500 Internal Server Error",
        "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.",
    )]);
    let error = match chat_model(url, "future-gateway-model")
        .turn(
            "context",
            &json!({"messages":[{"role":"user","content":"hi"}]}),
            &json!([]),
            &CancellationToken::new(),
        )
        .await
    {
        Err(error) => error,
        Ok(_) => panic!("a server error must stay failed"),
    };
    assert_eq!(error.code, "model_http_rejected");
    assert_eq!(error.http_status, Some(500));
    let bodies = captured
        .recv_timeout(Duration::from_secs(5))
        .expect("one request");
    assert_eq!(bodies.len(), 1);
}

fn chat_frame(content: &str, finish: Option<&str>) -> String {
    let chunk = json!({"choices":[{"index":0,"delta":{"content":content},"finish_reason":finish}]});
    format!("data: {chunk}\n\n")
}

async fn send_with_retry_deadline(
    model: &NativeModel,
    retry_deadline: Option<tokio::time::Instant>,
) -> Result<peer_runtime::model::ModelTurn, peer_runtime::model::ModelError> {
    model
        .prepare_request(
            "context",
            &json!({"messages":[{"role":"user","content":"stream past the replay window"}]}),
            &json!([]),
            &LiveHistory::default(),
        )
        .unwrap()
        .send_with_deltas(&CancellationToken::new(), retry_deadline, async |_| Ok(()))
        .await
}

#[tokio::test]
async fn retry_deadline_does_not_abort_model_stream_after_http_200() {
    let (url, done, thread) = streaming_server(
        vec![
            (Duration::from_millis(300), chat_frame("hello ", None)),
            (Duration::from_millis(40), chat_frame("world", Some("stop"))),
            (Duration::from_millis(20), "data: [DONE]\n\n".to_owned()),
        ],
        false,
    );
    let model = NativeModel::new(
        ModelConfig {
            endpoint: url,
            model: "model".into(),
            provider: "openai".into(),
            wire: Wire::Chat,
            generation: GenerationOptions::default(),
        },
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    let started = std::time::Instant::now();
    // Headers return immediately. The body continues past this 150ms budget.
    let retry_deadline = tokio::time::Instant::now() + Duration::from_millis(150);
    let turn = send_with_retry_deadline(&model, Some(retry_deadline))
        .await
        .expect("a live HTTP 200 stream must outlive the replay window");
    assert_eq!(turn.content, "hello world");
    assert!(
        started.elapsed() > Duration::from_millis(300),
        "the stream must keep reading after the replay deadline, elapsed {:?}",
        started.elapsed()
    );
    tokio::time::timeout(Duration::from_secs(3), done)
        .await
        .unwrap()
        .unwrap()
        .expect("the provider must finish the SSE body");
    thread.join().unwrap();
}

#[tokio::test]
async fn admitted_headers_keep_the_full_request_deadline() {
    let (url, closed, thread, _request) = server(None);
    let model = NativeModel::new(
        ModelConfig {
            endpoint: url,
            model: "model".into(),
            provider: "openai".into(),
            wire: Wire::Chat,
            generation: GenerationOptions::default(),
        },
        None,
        Duration::from_millis(600),
    )
    .unwrap();
    let started = std::time::Instant::now();
    let error = match send_with_retry_deadline(
        &model,
        Some(tokio::time::Instant::now() + Duration::from_millis(150)),
    )
    .await
    {
        Err(error) => error,
        Ok(_) => panic!("headers past the replay budget must time out"),
    };
    let elapsed = started.elapsed();
    assert_eq!(error.code, "model_timeout");
    assert_eq!(error.failure_phase, Some(ModelFailurePhase::Headers));
    assert!(
        elapsed >= Duration::from_millis(550),
        "header wait must retain its configured budget, elapsed {elapsed:?}"
    );
    tokio::time::timeout(Duration::from_millis(600), closed)
        .await
        .unwrap()
        .unwrap()
        .expect("a header timeout must release the socket");
    thread.join().unwrap();
}

#[tokio::test]
async fn expired_retry_deadline_fails_model_before_connect() {
    let model = NativeModel::new(
        ModelConfig {
            endpoint: "http://127.0.0.1:1/chat/completions".into(),
            model: "model".into(),
            provider: "openai".into(),
            wire: Wire::Chat,
            generation: GenerationOptions::default(),
        },
        None,
        Duration::from_secs(2),
    )
    .unwrap();
    let started = std::time::Instant::now();
    let error = match send_with_retry_deadline(
        &model,
        Some(tokio::time::Instant::now() - Duration::from_millis(5)),
    )
    .await
    {
        Err(error) => error,
        Ok(_) => panic!("an elapsed replay deadline must not open a socket"),
    };
    assert_eq!(error.code, "model_timeout");
    assert_eq!(error.failure_phase, Some(ModelFailurePhase::Connect));
    assert!(error.http_status.is_none());
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "expired replay budget must fail before connect, elapsed {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn heartbeats_and_stalled_publish_have_distinct_finite_budgets() {
    for blocked in [false, true] {
        let chunks = if blocked {
            vec![(Duration::ZERO, chat_frame("partial", None))]
        } else {
            vec![(Duration::from_millis(50), ": heartbeat\n\n".into()); 32]
        };
        let (url, _done, thread) = streaming_server(chunks, true);
        let model = NativeModel::new(
            ModelConfig {
                endpoint: url,
                model: "model".into(),
                provider: "openai".into(),
                wire: Wire::Chat,
                generation: GenerationOptions::default(),
            },
            None,
            Duration::from_millis(1100),
        )
        .unwrap();
        let result = model
            .prepare_request(
                "context",
                &json!({"messages":[{"role":"user","content":"wait"}]}),
                &json!([]),
                &LiveHistory::default(),
            )
            .unwrap()
            .send_with_deltas(&CancellationToken::new(), None, async |_| {
                std::future::pending().await
            })
            .await;
        let error = result.err().unwrap();
        assert_eq!(error.code, "model_timeout");
        assert_eq!(
            error.failure_phase,
            Some(if blocked {
                ModelFailurePhase::Publish
            } else {
                ModelFailurePhase::NoProgress
            })
        );
        thread.join().unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn delayed_headers_then_108_seconds_of_live_deltas_survive_replay_window() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::{Instant, advance};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/chat/completions", listener.local_addr().unwrap());
    let model = NativeModel::new(
        ModelConfig {
            endpoint,
            model: "model".into(),
            provider: "openai".into(),
            wire: Wire::Chat,
            generation: GenerationOptions::default(),
        },
        None,
        Duration::from_secs(45),
    )
    .unwrap();
    let now = Instant::now();
    let received = tokio::sync::Notify::new();
    let client = async {
        model
            .prepare_request(
                "context",
                &json!({"messages":[{"role":"user","content":"long reply"}]}),
                &json!([]),
                &LiveHistory::default(),
            )
            .unwrap()
            .send_with_deltas(
                &CancellationToken::new(),
                Some(now + Duration::from_secs(2)),
                async |delta| {
                    if matches!(delta, ModelDelta::Text(_)) {
                        received.notify_one();
                    }
                    Ok(())
                },
            )
            .await
    };
    let provider = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        socket.set_nodelay(true).unwrap();
        let mut request = vec![];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            assert_ne!(socket.read_buf(&mut request).await.unwrap(), 0);
        }
        advance(Duration::from_secs(35)).await;
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        for _ in 0..9 {
            socket
                .write_all(chat_frame("文", None).as_bytes())
                .await
                .unwrap();
            received.notified().await;
            advance(Duration::from_secs(12)).await;
        }
        socket
            .write_all(format!("{}data: [DONE]\n\n", chat_frame("完", Some("stop"))).as_bytes())
            .await
            .unwrap();
    };
    // Prevent Tokio from jumping to the next timer while loopback I/O is pending.
    let keep_clock_manual = async {
        let start = std::time::Instant::now();
        loop {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "mock provider stalled"
            );
            tokio::task::yield_now().await;
        }
    };
    let result = tokio::select! {r=async{tokio::join!(client,provider)}=>r.0,_=keep_clock_manual=>unreachable!()};
    assert_eq!(result.unwrap().content, "文文文文文文文文文完");
    assert!(now.elapsed() >= Duration::from_secs(143));
}
