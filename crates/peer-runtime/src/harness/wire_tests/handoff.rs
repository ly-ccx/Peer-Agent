use super::super::{HarnessTranscript, task::IsolatedRequest};
use super::*;
use std::sync::{Arc, Mutex};

#[test]
fn handoff_external_requires_native_tool_suppression() {
    for kind in [RuntimeKind::Codex, RuntimeKind::Acp] {
        assert!(!IsolatedRequest::supports_handoff_summary(kind));
    }
    assert!(IsolatedRequest::supports_handoff_summary(
        RuntimeKind::ClaudeCode
    ));
}

#[tokio::test]
async fn handoff_source_cli_has_no_tools_or_resume_and_checks_runtime_init() {
    for case in ["normal", "changed", "read", "revoked"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let ws = root.join("isolated");
        let cfg = home.join("cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir(&ws).unwrap();
        let args_capture = root.join("cli.json");
        let script = install(
            &root,
            "source",
            &format!(
                r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
session = args[args.index("--session-id")+1]
def emit(**v):
    print(json.dumps(v), flush=True)
for raw in sys.stdin:
    m = json.loads(raw)
    if m["type"] == "control_request":
        emit(type="control_response",response=dict(subtype="success",request_id=m["request_id"],response=dict()))
    elif m["type"] == "user":
        with open({args_capture:?}, "w") as f:
            json.dump([args, m["message"]["content"]], f)
        emit(type="system",subtype="init",session_id=session,model="other" if "{case}"=="changed" else "fixture",tools=["Read"] if "{case}"=="read" else [])
        emit(type="assistant", session_id=session, message=dict(id="m-1", content=[dict(type="text",text="summary")]))
        emit(type="result",session_id=session,subtype="success",is_error=False,result="summary",usage=dict(input_tokens=12,output_tokens=5))
        break
"#
            ),
        );
        let mut config =
            crate::manifest::preset(crate::manifest::ManifestCatalog::get("claude_code").unwrap());
        config.settings.binary_path = Some(script.to_string_lossy().into_owned());
        let frozen = crate::manifest::FrozenRuntimeInstance {
            revision: 1,
            instance: config,
        };
        let mut launch = super::super::cli_resolve::fixture_launch(&script);
        launch.config_override = Some(("CLAUDE_CONFIG_DIR".into(), cfg));
        let mut driver = super::super::ClaudeStreamJsonDriver::connect_summary(
            super::super::AdmittedClaudeLaunch::new(launch),
            &frozen,
            &ws,
            &home,
            "fixture",
        )
        .await
        .unwrap();
        let phases = Arc::new(Mutex::new(Vec::new()));
        let capture = phases.clone();
        let tr =
            HarnessTranscript::handoff_summary(&home, &conversation(&home), "bot", move |evt| {
                if evt["runtimeProtocol"]["phase"] == "usage_diagnostic" {
                    assert_eq!(evt["runtimeProtocol"]["providerRequestCount"], 1);
                }
                capture
                    .lock()
                    .unwrap()
                    .push(evt["runtimeProtocol"]["phase"].as_str().unwrap().to_owned());
                if case == "revoked" {
                    return Err("revoked");
                }
                Ok(true)
            });
        let result = driver
            .start(identity(RuntimeKind::ClaudeCode), tr, "history only", &[])
            .await;
        if case == "revoked" {
            assert_eq!(result.unwrap_err(), "revoked");
            driver.stop().await.unwrap();
            assert!(!args_capture.exists());
            continue;
        }
        result.unwrap();
        let result = driver.next(&crate::CancellationToken::new()).await;
        if case == "normal" {
            assert!(
                matches!(result,Ok(super::super::ClaudeObservation::Text(ref text)) if text=="summary"),
                "{result:?}"
            );
            let result = driver.next(&crate::CancellationToken::new()).await;
            assert!(
                matches!(result,Ok(super::super::ClaudeObservation::Completed {success:true, result:Some(ref text)}) if text=="summary"),
                "{result:?}"
            );
            assert_eq!(
                *phases.lock().unwrap(),
                ["dispatch", "usage_diagnostic", "terminal"]
            );
            // Wait for this isolated outbox to finish before deleting its HOME.
            let mut deliveries = fs::read_dir(home.join("conversations/.usage-ready"))
                .unwrap()
                .filter_map(|entry| entry.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "json"));
            let row: serde_json::Value =
                serde_json::from_slice(&fs::read(deliveries.next().unwrap()).unwrap()).unwrap();
            assert_eq!(row["ledger_row"]["model"], "fixture");
            assert_eq!(row["ledger_row"]["totalTokens"], 17);
            assert!(deliveries.next().is_none());
            tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    let status =
                        peer_store::ConversationStore::pending_usage_status(&home).unwrap();
                    assert_eq!(status["coverageGaps"], 0);
                    if status["count"] == 0 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        } else {
            assert_eq!(result.unwrap_err(), "runtime_authority_changed");
            assert_eq!(*phases.lock().unwrap(), ["dispatch"]);
        }
        driver.stop().await.unwrap();
        let capture: serde_json::Value =
            serde_json::from_slice(&fs::read(&args_capture).unwrap()).unwrap();
        let args = capture[0].as_array().unwrap();
        for (flag, value) in [
            ("--tools", ""),
            ("--allowedTools", ""),
            ("--setting-sources", ""),
            ("--model", "fixture"),
            ("--permission-mode", "dontAsk"),
        ] {
            assert!(
                args.windows(2).any(|a| a[0] == flag && a[1] == value),
                "{flag}"
            );
        }
        for flag in ["--mcp-config", "--resume", "--add-dir"] {
            assert!(!args.iter().any(|a| a == flag));
        }
        assert!(args.iter().any(|a| a == "--strict-mcp-config"));
        assert_eq!(capture[1], "history only");
        assert_eq!(fs::read_dir(&ws).unwrap().count(), 0);
    }
}
