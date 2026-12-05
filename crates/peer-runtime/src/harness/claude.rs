use super::process::ManagedCli;
use std::path::Path;

/// The control request initializes the streaming client without submitting a
/// user message. A version string alone cannot prove a permission callback.
pub(super) async fn handshake(exe: &Path, dir: &Path) -> Result<(), &'static str> {
    let mut cli = ManagedCli::spawn(
        exe,
        &[
            "-p",
            "--verbose",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--tools",
            "",
            "--strict-mcp-config",
            "--setting-sources",
            "",
        ],
        dir,
        dir,
    )
    .await
    .map_err(|_| "runtime_spawn_failed")?;
    let request = uuid::Uuid::new_v4().to_string();
    let result = tokio::time::timeout(std::time::Duration::from_millis(400), async {
        cli.send(
            &serde_json::json!({"type":"control_request","request_id":request,
            "request":{"subtype":"initialize"}}),
        )
        .await
        .ok()?;
        for _ in 0..16 {
            let reply: serde_json::Value =
                serde_json::from_slice(&cli.line(64 * 1024).await.ok()?).ok()?;
            if reply["type"] == "control_response" && reply["response"]["request_id"] == request {
                return (reply["response"]["subtype"] == "success").then_some(());
            }
        }
        None
    })
    .await;
    cli.stop().await.map_err(|_| "runtime_stop_unconfirmed")?;
    result
        .map_err(|_| "runtime_probe_timeout")?
        .ok_or("runtime_handshake_failed")
}
