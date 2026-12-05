use super::process::ManagedCli;
use serde_json::{Value, json};
use std::path::Path;

pub(super) async fn handshake(exe: &Path, dir: &Path) -> Result<(), &'static str> {
    let mut cli = ManagedCli::spawn(exe, &["app-server", "--stdio"], dir, dir)
        .await
        .map_err(|_| "runtime_spawn_failed")?;
    let result = tokio::time::timeout(std::time::Duration::from_millis(400), async {
        cli.send(&json!({"id":1,"jsonrpc":"2.0","method":"initialize","params":{
            "clientInfo":{"name":"peer-core","version":env!("CARGO_PKG_VERSION")},"capabilities":{}
        }})).await.ok()?;
        let reply: Value = serde_json::from_slice(&cli.line(64 * 1024).await.ok()?).ok()?;
        if reply["id"] != 1 || !reply["result"]["userAgent"].is_string() {
            return None;
        }
        cli.send(&json!({"jsonrpc":"2.0","method":"initialized"}))
            .await
            .ok()?;
        Some(())
    })
    .await;
    cli.stop().await.map_err(|_| "runtime_stop_unconfirmed")?;
    result
        .map_err(|_| "runtime_probe_timeout")?
        .ok_or("runtime_handshake_failed")
}
