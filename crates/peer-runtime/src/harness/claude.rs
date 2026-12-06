use super::{cli_resolve::ResolvedLaunch, process::ManagedCli};
use std::path::Path;

/// The control request initializes the streaming client without submitting a
/// user message. A version string alone cannot prove a permission callback.
#[cfg(not(unix))]
pub(super) async fn handshake(launch: &ResolvedLaunch, dir: &Path) -> Result<(), &'static str> {
    let mut cli = ManagedCli::spawn(
        launch,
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
pub(super) async fn handshake(launch: &ResolvedLaunch, dir: &Path) -> Result<(), &'static str> {
    let helper = std::env::current_exe().map_err(|_| "runtime_private_hook_unavailable")?;
    let mut session =
        ClaudeCodeHarness::connect(launch, &helper, dir, dir, "probe", None, None).await?;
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
    use super::{ManagedCli, ResolvedLaunch};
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
    type Authorize<'a> = dyn FnMut(
            &RuntimeFrozenIdentity,
            &str,
            &str,
            &str,
            &str,
        ) -> Option<crate::harness::HarnessApproval<'a>>
        + 'a;
    pub struct ClaudeTurn<'a> {
        pub identity: RuntimeFrozenIdentity,
        pub prompt: &'a str,
        pub transcript: &'a crate::harness::HarnessTranscript,
        pub cancel: &'a CancellationToken,
        /// Recheck the lease, projection, scope and exact one-time grant.
        pub authorize: &'a mut Authorize<'a>,
        pub output: &'a mut dyn FnMut(&Value) -> Result<(), &'static str>,
    }
    impl ClaudeCodeHarness {
        pub(in crate::harness) async fn connect(
            launch: &ResolvedLaunch,
            helper: &Path,
            home: &Path,
            scope: &Path,
            lease: &str,
            rounds: impl Into<Option<usize>>,
            resume: Option<uuid::Uuid>,
        ) -> Result<Self, &'static str> {
            let rounds = rounds.into();
            if rounds == Some(0) || lease.is_empty() {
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
            let limit = rounds.map(|limit| limit.to_string());
            let mut args = vec![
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
            ];
            if let Some(limit) = &limit {
                args.extend(["--max-turns", limit]);
            }
            args.extend([
                if resume.is_some() {
                    "--resume"
                } else {
                    "--session-id"
                },
                &session,
            ]);
            let mut cli = ManagedCli::spawn(launch, &args, &scope, home)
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
            self.bridge.revoke();
            self.closed = true;
            self.cli
                .stop()
                .await
                .map_err(|_| "runtime_stop_unconfirmed")
        }
        async fn stream(
            &mut self,
            turn: &mut ClaudeTurn<'_>,
            mut progress: crate::progress::StallDetector,
        ) -> Result<Value, &'static str> {
            use crate::progress::{ProgressDecision, ProgressFact, STALLED};
            let prompt = if progress.reminder_pending() {
                format!("{}\n\n{}", turn.prompt, progress.reminder())
            } else {
                turn.prompt.to_owned()
            };
            self.cli
                .send(
                    &json!({"type":"user","session_id":self.session,"parent_tool_use_id":null,
                "message":{"role":"user","content":prompt}}),
                )
                .await
                .map_err(|_| "runtime_disconnected")?;
            let mut observed = std::collections::BTreeSet::new();
            let mut admitted = std::collections::BTreeSet::new();
            let mut calls = std::collections::BTreeMap::new();
            loop {
                let group = self.cli.group();
                let mut authorize = |identity: &RuntimeFrozenIdentity,
                                     lease: &str,
                                     id: &str,
                                     tool: &str,
                                     digest: &str| {
                    let allowed = tool == "Read"
                        && (turn.authorize)(identity, lease, id, tool, digest).is_some_and(
                            |grant| grant.permits(identity, id, "local.file.read", digest),
                        );
                    if allowed {
                        admitted.insert(id.to_owned());
                    }
                    allowed
                };
                let line = tokio::select! {
                    biased;
                    _=turn.cancel.cancelled()=>return Err("runtime_cancelled"),
                    served=self.bridge.service(group,&self.session,&self.scope,&turn.identity,&self.lease,&mut authorize)=>{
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
                        if let Some(id) = event["message"]["id"]
                            .as_str()
                            .filter(|s| !s.is_empty() && s.len() <= 256)
                        {
                            observed.insert(id.to_owned());
                        }

                        if let Some(content) = event["message"]["content"].as_array() {
                            for block in content.iter().filter(|b| b["type"] == "tool_use") {
                                if block["name"] == "Read"
                                    && calls.len() < 32
                                    && let Some(id) = block["id"].as_str()
                                {
                                    calls.insert(id.to_owned(), block["input"].clone());
                                }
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
                    Some("user") => {
                        let observations: Vec<_> = event["message"]["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|block| block["type"] == "tool_result")
                            .filter_map(|block| {
                                let id = block["tool_use_id"].as_str()?;
                                let args = calls.remove(id)?;
                                if !admitted.remove(id) {
                                    return None;
                                }
                                let status = if block["is_error"] == true {
                                    "failed"
                                } else {
                                    "success"
                                };
                                ProgressFact::settled(
                                    "claude.Read",
                                    &args,
                                    &json!({
                                        "status":status,"output":block["content"],
                                    }),
                                    id,
                                )
                            })
                            .collect();
                        if !observations.is_empty() {
                            let decision = progress.settle_round(observations);
                            turn.transcript
                                .record_progress(&turn.identity, &progress, decision)?;
                            match decision {
                                ProgressDecision::Continue => {}
                                ProgressDecision::Remind => {
                                    self.cli.send(&json!({"type":"user","session_id":self.session,"parent_tool_use_id":null,
                                        "message":{"role":"user","content":progress.reminder()}})).await
                                        .map_err(|_| "runtime_disconnected")?;
                                }
                                ProgressDecision::Stalled => return Err(STALLED),
                            }
                        }
                    }
                    Some("stream_event" | "rate_limit_event") => (turn.output)(&event)?,
                    Some("result") => {
                        let usage = &event["usage"];
                        if !observed.is_empty()
                            && let (Some(input), Some(output)) = (
                                usage["input_tokens"].as_u64(),
                                usage["output_tokens"].as_u64(),
                            )
                        {
                            let optional = |key: &str| {
                                if usage[key].is_null() {
                                    Ok(0)
                                } else {
                                    usage[key].as_u64().ok_or("runtime_invalid_usage")
                                }
                            };
                            let cached = optional("cache_read_input_tokens")?;
                            let written = optional("cache_creation_input_tokens")?;
                            let total = [input, output, cached, written]
                                .into_iter()
                                .try_fold(0u64, u64::checked_add)
                                .ok_or("runtime_invalid_usage")?;
                            let usage = peer_protocol::RuntimeTurnUsage {
                                provider_request_count: observed.len() as u64,
                                amounts: peer_protocol::UsageAmounts {
                                    input_tokens: input,
                                    output_tokens: output,
                                    cache_read_tokens: cached,
                                    cache_write_tokens: written,
                                    total_tokens: total,
                                },
                                request_breakdown: vec![],
                            };
                            turn.transcript.settle_usage(
                                &turn.identity,
                                &self.session,
                                observed
                                    .first()
                                    .filter(|_| observed.len() == 1)
                                    .map(String::as_str),
                                &usage,
                            )?;
                        }
                        let status = if event["subtype"] == "success" && event["is_error"] != true {
                            "completed"
                        } else {
                            "failed"
                        };
                        turn.transcript
                            .finish(&turn.identity, status, &self.session)?;
                        return Ok(event);
                    }
                    _ => (),
                }
            }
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
            let progress = turn.transcript.progress(&turn.identity)?;
            if progress.stalled() {
                return Err(crate::progress::STALLED);
            }
            turn.transcript.begin(&turn.identity, &self.session)?;
            self.dispatched = Some(turn.identity.clone());
            match tokio::time::timeout(Duration::from_secs(300), self.stream(&mut turn, progress))
                .await
            {
                Ok(Ok(result)) => {
                    self.bridge.revoke();
                    self.dispatched = None;
                    Ok(result)
                }
                result => {
                    self.stop().await?;
                    if turn.cancel.is_cancelled()
                        || !matches!(result, Ok(Err(crate::progress::STALLED)))
                    {
                        Err("runtime_attempt_effect_unknown")
                    } else {
                        Err(crate::progress::STALLED)
                    }
                }
            }
        }
    }
}
#[cfg(unix)]
pub use session::{ClaudeCodeHarness, ClaudeTurn};
