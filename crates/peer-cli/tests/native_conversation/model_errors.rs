use super::*;

// ADR 161 D2.5 maintenance diagnostics can interleave with JSON billing events.
fn billing_event(line: &str) -> Option<Value> {
    fn digits(s: &str) -> bool {
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
    }

    let maintenance = if let Some(percent) = line.strip_prefix("store-index low disk free=") {
        percent
            .strip_suffix('%')
            .and_then(|s| s.split_once('.'))
            .is_some_and(|(whole, tenth)| digits(whole) && tenth.len() == 1 && digits(tenth))
    } else if let Some(lag) = line.strip_prefix("store-index checkpoint lag=") {
        digits(lag)
    } else if let Some(code) = line.strip_prefix("store-index entity projection pending ") {
        code.split('_')
            .all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_uppercase()))
    } else {
        false
    };
    (!maintenance).then(|| serde_json::from_str::<Value>(line).unwrap())
}

#[test]
fn only_store_maintenance_can_bypass_json_parsing() {
    for line in [
        "store-index low disk free=12.0%",
        "store-index checkpoint lag=42",
        "store-index entity projection pending BACKGROUND_READ_FAILED",
    ] {
        assert_eq!(billing_event(line), None);
    }
    assert_eq!(billing_event("{}"), Some(serde_json::json!({})));
    for line in [
        "error: something",
        "model_auth_rejected",
        "store-index low disk free=.0%",
        "store-index low disk free=12.00%",
        "store-index low disk free=12.0% error",
        "store-index checkpoint lag=",
        "store-index checkpoint lag=-1",
        "store-index entity projection pending model_auth_rejected",
        "store-index entity projection pending CODE error",
    ] {
        assert!(
            std::panic::catch_unwind(|| billing_event(line)).is_err(),
            "{line}"
        );
    }
}

// Billing is independent of command output. Require retries to settle on restart.
fn assert_no_command_error(fixture: &Ordinary, output: &Output) {
    if output.stderr.is_empty() {
        return;
    }
    let home = fixture.home();
    for line in std::str::from_utf8(&output.stderr).unwrap().lines() {
        let Some(event) = billing_event(line) else {
            continue;
        };
        assert_eq!(event.as_object().unwrap().len(), 8);
        let hash = event["key_hash"].as_str().unwrap();
        match event["stage"].as_str() {
            Some("terminal") => {
                assert_eq!(hash, "store-index");
                assert_eq!(event["next_retry_ms"], 0);
            }
            Some("outbox") => {
                assert!(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
                assert!(
                    home.join("conversations/.usage-ready")
                        .join(format!("{hash}.json"))
                        .is_file()
                );
                assert!(event["next_retry_ms"].as_u64().unwrap() > 0);
            }
            _ => panic!("unexpected stderr: {event}"),
        }
        assert!(matches!(
            event["code"].as_str(),
            Some("BACKGROUND_VERSION_CHANGED" | "BACKGROUND_READ_FAILED")
        ));
        assert_eq!(event["manual"], false);
        assert_eq!(event["backlog"], 1);
        assert!(event["oldest_pending_ms"].is_u64());
        assert!((1..10).contains(&event["attempt"].as_u64().unwrap()));
    }
    let store = ConversationStore::new(&home);
    store.resume_usage_delivery();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match ConversationStore::pending_usage_status(&home) {
            Ok(status) if status["count"] == 0 => {
                assert_eq!(status["coverageGaps"], 0);
                break;
            }
            Ok(_) | Err(peer_store::StoreError::VersionChanged) => (),
            Err(error) => panic!("{error:?}"),
        }
        assert!(Instant::now() < deadline, "billing did not recover");
        thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        peer_store::usage_queries::read_usage_request_tail(&home, 2).len(),
        1
    );
}

#[test]
fn public_exec_distinguishes_unavailable_model_configuration_from_bad_selection() {
    let fixture = Ordinary::new();
    std::fs::create_dir(fixture.home()).unwrap();
    let config = fixture.home().join("llm-providers.json");
    let damaged = b"{incomplete";
    std::fs::write(&config, damaged).unwrap();
    let result = fixture.run(None, &["Inspect the workspace"], None);
    assert_eq!(result.status.code(), Some(3), "{result:?}");
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8_lossy(&result.stderr).contains("model_config_invalid"));
    assert_eq!(std::fs::read(&config).unwrap(), damaged);
    assert!(!fixture.home().join("conversations").exists());

    let server = Server::new(vec![]);
    let result = fixture.run(
        Some(&server),
        &["--model", "missing", "Inspect the workspace"],
        None,
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(result.stdout.is_empty());
    assert!(server.requests.lock().unwrap().is_empty());
    assert!(!fixture.home().join("conversations").exists());
}

#[test]
fn public_exec_distinguishes_model_access_rejection_from_other_http_errors() {
    for (status, reason, body, exit, error) in [
        (
            401,
            "Unauthorized",
            "maximum context length",
            3,
            "model_auth_rejected",
        ),
        (403, "Forbidden", "", 3, "model_auth_rejected"),
        (
            407,
            "Proxy Authentication Required",
            "",
            1,
            "model_http_rejected",
        ),
        (
            503,
            "Service Unavailable",
            "credential unavailable",
            1,
            "model_http_rejected",
        ),
    ] {
        let fixture = Ordinary::new();
        // Keep this fixture focused on terminal error mapping. A transient
        // 503 without a long Retry-After would recover inside the same turn.
        let retry_after = if status == 503 {
            "Retry-After: 600\r\n"
        } else {
            ""
        };
        let rejected = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\n{retry_after}Connection: close\r\n\r\n{body}",
            body.len()
        );
        let server = Server::new(vec![
            reply_tool("write_file", json!({"path":"effect.txt","content":"once"})),
            rejected,
        ]);
        let output = fixture.run(
            Some(&server),
            &["--access", "full", "--output-format", "json", "Write once"],
            None,
        );
        assert_eq!(
            output.status.code(),
            Some(exit),
            "{status}: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        let result = fixture.assert_settled(&output, 2, 1);
        assert_eq!(result["ok"], false);
        assert!(result["result"].is_null());
        assert_eq!(result["error"], error);
        assert_eq!(result["usage"]["totalTokens"], 16);
        assert_eq!(result["usage"]["providerRequestCount"], 2);
        assert_eq!(fixture.metadata()["runtimeExecution"]["unknownUsage"], true);
        assert_no_command_error(&fixture, &output);
        assert_eq!(server.requests.lock().unwrap().len(), 2);
        assert_eq!(
            std::fs::read_to_string(fixture.workspace().join("effect.txt")).unwrap(),
            "once"
        );
    }
}

#[test]
fn public_exec_preserves_confirmed_effect_when_compaction_request_loses_model_access() {
    let fixture = Ordinary::new();
    let server = Server::new(vec![
        reply_tool("write_file", json!({"path":"effect.txt","content":"once"})),
        overflow_reply(),
        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
    ]);
    let output = fixture.run(
        Some(&server),
        &["--access", "full", "--output-format", "json", "Write once"],
        None,
    );
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let result = fixture.assert_settled(&output, 2, 1);
    assert_eq!(result["error"], "model_auth_rejected");
    assert_eq!(result["usage"]["totalTokens"], 16);
    assert_eq!(result["usage"]["providerRequestCount"], 3);
    assert_eq!(fixture.metadata()["runtimeExecution"]["unknownUsage"], true);
    assert_eq!(server.requests.lock().unwrap().len(), 3);
    let store = ConversationStore::new(fixture.home());
    let id = result["sessionId"].as_str().unwrap();
    let history = store.read_committed(id, None, 8 * 1024 * 1024).unwrap();
    assert!(
        history
            .history
            .messages
            .iter()
            .all(|message| message.get("_compaction").is_none()),
        "the denied summary did not commit a compaction marker"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.workspace().join("effect.txt")).unwrap(),
        "once"
    );
}

#[test]
fn closed_stdout_preserves_the_settled_exit_and_does_not_retry_an_effect() {
    for (last_reply, exit) in [
        (reply_text("Delivered."), 0),
        (
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
            3,
        ),
    ] {
        let fixture = Ordinary::new();
        let model = Server::new(vec![
            reply_tool(
                "write_file",
                json!({"path":"effect.txt","content":"confirmed"}),
            ),
            last_reply,
        ]);
        let mut child = fixture
            .command(Some(&model))
            .args([
                "--mode",
                "chat",
                "--access",
                "full",
                "--output-format",
                "json",
                "Write the fixture exactly once",
            ])
            .spawn()
            .unwrap();
        drop(child.stdout.take().unwrap());
        let output = wait(child);
        assert_eq!(output.status.code(), Some(exit), "{output:?}");
        assert_no_command_error(&fixture, &output);
        assert_eq!(model.requests.lock().unwrap().len(), 2);
        assert_eq!(
            std::fs::read_to_string(fixture.workspace().join("effect.txt")).unwrap(),
            "confirmed"
        );
        let metadata = fixture.metadata();
        let id = metadata["id"].as_str().unwrap();
        let store = ConversationStore::new(fixture.home());
        let run = store.read_conversation_execution(id).unwrap().unwrap();
        assert!(run.permits_new_run() && run.usage_committed && run.pending_tools.is_empty());
        let history = store.read_committed(id, None, 1024 * 1024).unwrap();
        let calls = history
            .history
            .messages
            .iter()
            .filter_map(|row| row["segments"].as_array())
            .flatten()
            .filter(|segment| segment["type"] == "tool-call")
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["result"]["status"], "success");
        let call_id = calls[0]["toolCallId"].as_str().unwrap();
        assert_eq!(
            peer_store::ToolProvenance::new(fixture.home())
                .find_for_conversation(id, &[format!("tool-result://{call_id}")], None)
                .unwrap()
                .len(),
            1
        );
    }
}
