use super::process::ManagedCli;
use std::path::Path;

/// The control request initializes the streaming client without submitting a
/// user message. A version string alone cannot prove a permission callback.
#[cfg(not(unix))]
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
    let result = initialize(&mut cli).await;
    cli.stop().await.map_err(|_| "runtime_stop_unconfirmed")?;
    result
}
#[cfg(unix)]
pub(super) async fn handshake(exe: &Path, dir: &Path) -> Result<(), &'static str> {
    let helper = std::env::current_exe().map_err(|_| "runtime_private_hook_unavailable")?;
    let mut session = ClaudeCodeHarness::connect(exe, &helper, dir, dir, "probe", 1, None).await?;
    session.stop().await
}
async fn initialize(cli: &mut ManagedCli) -> Result<(), &'static str> {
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
    result
        .map_err(|_| "runtime_probe_timeout")?
        .ok_or("runtime_handshake_failed")
}

#[cfg(unix)]
mod session {
    use super::ManagedCli;
    use crate::{
        CancellationToken,
        harness::{HarnessRuntime, private_hook::Bridge},
    };
    use peer_protocol::runtime_harness::RuntimeFrozenIdentity;
    use serde_json::{Value, json};
    use std::{
        path::{Path, PathBuf},
        time::Duration,
    };

    pub struct ClaudeCodeHarness {
        cli: ManagedCli,
        bridge: Bridge,
        session: String,
        scope: PathBuf,
        lease: String,
        dispatched: Option<RuntimeFrozenIdentity>,
        closed: bool,
    }
    pub struct ClaudeTurn<'a> {
        pub identity: RuntimeFrozenIdentity,
        pub prompt: &'a str,
        pub cancel: &'a CancellationToken,
        /// Recheck the lease, projection, scope and exact one-time grant.
        pub authorize: &'a mut dyn FnMut(&RuntimeFrozenIdentity, &str, &str, &str, &str) -> bool,
        pub output: &'a mut dyn FnMut(&Value) -> Result<(), &'static str>,
    }
    impl ClaudeCodeHarness {
        pub(in crate::harness) async fn connect(
            exe: &Path,
            helper: &Path,
            home: &Path,
            scope: &Path,
            lease: &str,
            rounds: usize,
            resume: Option<uuid::Uuid>,
        ) -> Result<Self, &'static str> {
            if rounds == 0 || lease.is_empty() {
                return Err("runtime_scope_unverified");
            }
            let scope = scope
                .canonicalize()
                .map_err(|_| "runtime_scope_unverified")?;
            let bridge = Bridge::new().map_err(|_| "runtime_private_hook_unavailable")?;
            let settings = bridge
                .settings(helper)
                .map_err(|_| "runtime_private_hook_unavailable")?;
            let session = resume.unwrap_or_else(uuid::Uuid::new_v4).to_string();
            let rounds = rounds.to_string();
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
                    "Read",
                    "--strict-mcp-config",
                    "--setting-sources",
                    "",
                    "--settings",
                    &settings,
                    "--permission-mode",
                    "dontAsk",
                    "--max-turns",
                    &rounds,
                    if resume.is_some() {
                        "--resume"
                    } else {
                        "--session-id"
                    },
                    &session,
                ],
                &scope,
                home,
            )
            .await
            .map_err(|_| "runtime_spawn_failed")?;
            if let Err(code) = super::initialize(&mut cli).await {
                cli.stop().await.map_err(|_| "runtime_stop_unconfirmed")?;
                return Err(code);
            }
            Ok(Self {
                cli,
                bridge,
                session,
                scope,
                lease: lease.into(),
                dispatched: None,
                closed: false,
            })
        }
        pub fn unresolved_attempt(&self) -> Option<&RuntimeFrozenIdentity> {
            self.dispatched.as_ref()
        }
        pub async fn stop(&mut self) -> Result<(), &'static str> {
            if !self.closed && self.dispatched.is_some() {
                let _=tokio::time::timeout(Duration::from_millis(45),self.cli.send(&json!({"type":"control_request","request_id":uuid::Uuid::new_v4().to_string(),"request":{"subtype":"interrupt"}}))).await;
            }
            self.closed = true;
            self.cli
                .stop()
                .await
                .map_err(|_| "runtime_stop_unconfirmed")
        }
        async fn stream(&mut self, turn: &mut ClaudeTurn<'_>) -> Result<Value, &'static str> {
            self.cli
                .send(
                    &json!({"type":"user","session_id":self.session,"parent_tool_use_id":null,
                "message":{"role":"user","content":turn.prompt}}),
                )
                .await
                .map_err(|_| "runtime_disconnected")?;
            for _ in 0..8192 {
                let group = self.cli.group();
                let line = tokio::select! {
                    biased;
                    _=turn.cancel.cancelled()=>return Err("runtime_cancelled"),
                    served=self.bridge.service(group,&self.session,&self.scope,&turn.identity,&self.lease,turn.authorize)=>{
                        served.map_err(|_|"runtime_private_hook_denied")?;
                        continue;
                    }
                    frame=self.cli.line(128*1024)=>frame.map_err(|_|"runtime_disconnected")?,
                };
                let event: Value =
                    serde_json::from_slice(&line).map_err(|_| "runtime_invalid_frame")?;
                if event["type"] == "control_request" {
                    let id = event["request_id"]
                        .as_str()
                        .ok_or("runtime_invalid_frame")?;
                    self.cli.send(&json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":"No permission on this port"}})).await.map_err(|_|"runtime_disconnected")?;
                    continue;
                }
                if event["session_id"] != self.session {
                    return Err("runtime_scope_mismatch");
                }
                match event["type"].as_str() {
                    Some("assistant") => {
                        if let Some(content) = event["message"]["content"].as_array() {
                            for block in content.iter().filter(|b| b["type"] == "tool_use") {
                                self.bridge
                                    .observe(
                                        block["id"].as_str().ok_or("runtime_invalid_frame")?,
                                        block["name"].as_str().ok_or("runtime_invalid_frame")?,
                                        &block["input"],
                                    )
                                    .map_err(|_| "runtime_approval_replay")?;
                            }
                        }
                        (turn.output)(&event)?;
                    }
                    Some("stream_event" | "rate_limit_event") => (turn.output)(&event)?,
                    Some("result") => return Ok(event),
                    _ => (),
                }
            }
            Err("runtime_message_limit")
        }
    }
    impl HarnessRuntime<ClaudeTurn<'_>> for ClaudeCodeHarness {
        type Output = Result<Value, &'static str>;
        async fn drive(&mut self, mut turn: ClaudeTurn<'_>) -> Self::Output {
            if self.closed || self.dispatched.is_some() {
                return Err("runtime_attempt_effect_unknown");
            }
            if turn.cancel.is_cancelled() {
                return Err("runtime_cancelled");
            }
            self.dispatched = Some(turn.identity.clone());
            match tokio::time::timeout(Duration::from_secs(300), self.stream(&mut turn)).await {
                Ok(Ok(result)) => {
                    self.dispatched = None;
                    Ok(result)
                }
                _ => {
                    self.stop().await?;
                    Err("runtime_attempt_effect_unknown")
                }
            }
        }
    }
}
#[cfg(unix)]
pub use session::{ClaudeCodeHarness, ClaudeTurn};
