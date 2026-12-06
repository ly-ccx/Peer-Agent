use super::{cli_resolve::ResolvedLaunch, process::ManagedCli};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Debug, Default)]
pub(super) struct CodexModels {
    pub models: Vec<String>,
    pub shared_efforts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelPage {
    data: Vec<CatalogModel>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogModel {
    model: String,
    hidden: bool,
    supported_reasoning_efforts: Vec<EffortOption>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EffortOption {
    reasoning_effort: String,
}

pub(super) async fn handshake(
    launch: &ResolvedLaunch,
    dir: &Path,
) -> Result<CodexModels, &'static str> {
    let mut driver = CodexAppServerHarness::connect(launch, dir, dir).await?;
    // Some installations can initialize without a model catalog. A slow or
    // unavailable list must not make an otherwise valid handshake fail.
    let models = tokio::time::timeout(Duration::from_millis(200), driver.models())
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    driver
        .cli
        .stop()
        .await
        .map_err(|_| "runtime_stop_unconfirmed")?;
    Ok(models)
}

async fn initialize(cli: &mut ManagedCli) -> Result<(), &'static str> {
    let result = tokio::time::timeout(std::time::Duration::from_millis(2_500), async {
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
    result
        .map_err(|_| "runtime_probe_timeout")?
        .ok_or("runtime_handshake_failed")
}

pub(super) async fn schema(
    launch: &ResolvedLaunch,
    dir: &Path,
) -> Result<peer_protocol::runtime_harness::RuntimeCapabilities, &'static str> {
    use peer_protocol::runtime_harness::{ApprovalBridge, QuotaSource, RuntimeCapabilities};
    let output = dir.join("schema");
    std::fs::create_dir(&output).map_err(|_| "runtime_probe_directory")?;
    ManagedCli::collect(
        launch,
        &["app-server", "generate-json-schema", "--out", "schema"],
        dir,
        std::time::Duration::from_millis(3_000),
        1024,
        "runtime_schema_unavailable",
    )
    .await?;
    let verified = |filename: &str, required: &[&str]| {
        let path = if filename.contains("RequestApprovalParams") {
            output.join(filename)
        } else {
            output.join("v2").join(filename)
        };
        let Ok(meta) = path.symlink_metadata() else {
            return false;
        };
        if !meta.is_file() || meta.len() > 512 * 1024 {
            return false;
        }
        let Some(doc) = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            return false;
        };
        required
            .iter()
            .all(|field| doc["properties"].get(field).is_some())
    };
    if !verified(
        "ThreadStartParams.json",
        &["model", "sandbox", "approvalPolicy"],
    ) || !verified(
        "TurnStartParams.json",
        &["threadId", "input", "model", "effort"],
    ) {
        return Err("runtime_schema_incompatible");
    }
    Ok(RuntimeCapabilities {
        supports_direct_chat: true,
        supports_persistent_thread: verified("ThreadResumeParams.json", &["threadId"]),
        supports_resume: verified("ThreadResumeParams.json", &["threadId"]),
        supports_mid_turn_steer: verified("TurnSteerParams.json", &["expectedTurnId", "input"]),
        supports_approval_bridge: if verified(
            "CommandExecutionRequestApprovalParams.json",
            &["itemId", "threadId", "turnId"],
        ) && verified(
            "FileChangeRequestApprovalParams.json",
            &["itemId", "threadId", "turnId"],
        ) {
            ApprovalBridge::Callback
        } else {
            ApprovalBridge::ReadOnly
        },
        supports_cancel: verified("TurnInterruptParams.json", &["threadId", "turnId"]),
        supports_mcp_passthrough: false,
        supports_browser_native: false,
        supports_pre_dispatch_round_limit: false,
        supports_process_tree_containment: cfg!(windows),
        quota_source: QuotaSource::Combined,
        models: vec![],
        efforts: vec![],
    })
}

use super::HarnessRuntime;
use peer_protocol::runtime_harness::RuntimeFrozenIdentity;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    time::{Duration, Instant},
};

pub enum CodexOperation<'a> {
    Open {
        model: Option<String>,
        resume: Option<String>,
    },
    Start {
        identity: Box<RuntimeFrozenIdentity>,
        transcript: Box<super::HarnessTranscript>,
        input: String,
    },
    Steer(String),
    Interrupt,
    Next,
    /// Only a trusted host can answer a live, exact item ticket. Session-wide
    /// permission and exec-policy modifications are never sent on this port.
    Decide {
        ticket: uuid::Uuid,
        approval: Option<super::HarnessApproval<'a>>,
        checkout: Option<Box<super::WorkerCheckout>>,
    },
    Close,
}

#[derive(Debug, PartialEq)]
pub enum CodexObservation {
    Thread {
        id: String,
        model: String,
        effort: Option<String>,
        replaced_thread: Option<String>,
    },
    Turn(String),
    Delta(String),
    ReasoningSummaryDelta {
        item_id: String,
        summary_index: u64,
        delta: String,
    },
    WorkOutputDelta {
        item_id: String,
        kind: CodexWorkKind,
        delta: String,
    },
    Item {
        completed: bool,
        item: Value,
    },
    Approval {
        ticket: uuid::Uuid,
        method: String,
        item: Value,
        params: Value,
    },
    Usage(Value),
    RateLimits(Value),
    Completed {
        attempt: String,
        status: String,
        failure: Option<CodexTurnFailure>,
    },
    Ack,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CodexWorkKind {
    Command,
    FileChange,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CodexTurnFailure {
    Unauthorized,
    UsageLimit,
    RateLimit,
    Other,
}

impl CodexTurnFailure {
    fn from_wire(error: &Value) -> Self {
        let info = &error["codexErrorInfo"];
        match info.as_str() {
            Some("unauthorized") => Self::Unauthorized,
            Some(
                "usageLimitExceeded"
                | "sessionBudgetExceeded"
                | "apiKeySpendLimitExceeded"
                | "projectSpendLimitExceeded"
                | "organizationSpendLimitExceeded",
            ) => Self::UsageLimit,
            Some("rateLimitExceeded") => Self::RateLimit,
            _ if info["httpConnectionFailed"]["httpStatusCode"].as_u64() == Some(401) => {
                Self::Unauthorized
            }
            _ => Self::Other,
        }
    }
}

struct PendingApproval {
    ticket: uuid::Uuid,
    rpc_id: Value,
    deadline: Instant,
    proposed: Value,
}
pub struct CodexAppServerHarness {
    cli: ManagedCli,
    cwd: PathBuf,
    sequence: u64,
    thread: Option<String>,
    turn: Option<String>,
    attempt: Option<RuntimeFrozenIdentity>,
    transcript: Option<Box<super::HarnessTranscript>>,
    pending: Option<PendingApproval>,
    seen: BTreeSet<String>,
    items: BTreeMap<String, Value>,
    frames: VecDeque<Value>,
    poisoned: bool,
    progress: crate::progress::StallDetector,
    approved_items: BTreeMap<String, Value>,
}
fn wire_id(v: &Value) -> Result<String, &'static str> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .map(str::to_owned)
        .ok_or("runtime_invalid_identity")
}
impl CodexAppServerHarness {
    pub(super) async fn connect(
        launch: &ResolvedLaunch,
        cwd: &Path,
        home: &Path,
    ) -> Result<Self, &'static str> {
        let mut cli = ManagedCli::spawn(launch, &["app-server", "--stdio"], cwd, home)
            .await
            .map_err(|_| "runtime_spawn_failed")?;
        if let Err(err) = initialize(&mut cli).await {
            cli.stop().await.map_err(|_| "runtime_stop_unconfirmed")?;
            return Err(err);
        }
        Ok(Self {
            cli,
            cwd: cwd.to_owned(),
            sequence: 1,
            thread: None,
            turn: None,
            attempt: None,
            pending: None,
            transcript: None,
            seen: Default::default(),
            items: Default::default(),
            frames: Default::default(),
            poisoned: false,
            progress: Default::default(),
            approved_items: BTreeMap::new(),
        })
    }
    pub fn unresolved_attempt(&self) -> Option<&RuntimeFrozenIdentity> {
        self.attempt.as_ref()
    }
    async fn frame(&mut self) -> Result<Value, &'static str> {
        let bytes = self
            .cli
            .line(128 * 1024)
            .await
            .map_err(|_| "runtime_disconnected")?;
        serde_json::from_slice(&bytes).map_err(|_| "runtime_invalid_frame")
    }
    async fn request(&mut self, method: &str, params: Value) -> Result<Value, &'static str> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or("runtime_message_limit")?;
        let id = self.sequence;
        self.cli
            .send(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await
            .map_err(|_| "runtime_disconnected")?;
        for _ in 0..32 {
            let frame = self.frame().await?;
            if frame.get("method").is_some() && self.frames.len() < 32 {
                self.frames.push_back(frame);
            } else if frame["id"] == id && frame.get("method").is_none() {
                if let Some(error) = frame.get("error") {
                    return Err(
                        if method == "thread/resume"
                            && error["code"].as_i64() == Some(-32600)
                            && params["threadId"].as_str().is_some_and(|thread| {
                                error["message"].as_str().is_some_and(|message| {
                                    message.strip_prefix("no rollout found for thread id ")
                                        == Some(thread)
                                })
                            })
                        {
                            "runtime_thread_missing"
                        } else {
                            "runtime_request_rejected"
                        },
                    );
                }
                return frame.get("result").cloned().ok_or("runtime_invalid_frame");
            } else {
                return Err("runtime_unexpected_response");
            }
        }
        Err("runtime_message_limit")
    }

    async fn models(&mut self) -> Result<CodexModels, &'static str> {
        let mut cursor = None;
        let mut seen_cursors = BTreeSet::new();
        let mut models = BTreeSet::new();
        let mut shared_efforts: Option<BTreeSet<String>> = None;
        for _ in 0..4 {
            let reply = self
                .request(
                    "model/list",
                    json!({"cursor":cursor,"limit":50,"includeHidden":false}),
                )
                .await?;
            let page: ModelPage =
                serde_json::from_value(reply).map_err(|_| "runtime_invalid_frame")?;
            for row in page.data.into_iter().filter(|row| !row.hidden) {
                if row.model.is_empty() || row.model.len() > 256 {
                    return Err("runtime_invalid_frame");
                }
                models.insert(row.model);
                let supported: BTreeSet<_> = row
                    .supported_reasoning_efforts
                    .into_iter()
                    .map(|option| option.reasoning_effort)
                    .collect();
                match &mut shared_efforts {
                    Some(shared) => shared.retain(|effort| supported.contains(effort)),
                    None => shared_efforts = Some(supported),
                }
            }
            match page.next_cursor {
                None => {
                    return Ok(CodexModels {
                        models: models.into_iter().collect(),
                        shared_efforts: shared_efforts.unwrap_or_default().into_iter().collect(),
                    });
                }
                Some(next)
                    if !next.is_empty()
                        && next.len() <= 256
                        && seen_cursors.insert(next.clone()) =>
                {
                    cursor = Some(next)
                }
                Some(_) => return Err("runtime_invalid_frame"),
            }
        }
        Err("runtime_message_limit")
    }

    async fn open(
        &mut self,
        model: Option<String>,
        resume: Option<String>,
    ) -> Result<CodexObservation, &'static str> {
        let mut start = json!({"cwd":self.cwd,"sandbox":"read-only","approvalPolicy":"on-request","approvalsReviewer":"user"});
        if let Some(model) = model {
            start["model"] = json!(model);
        }
        let (reply, resumed, replaced_thread) = if let Some(thread) = resume {
            let mut params = start.clone();
            params["threadId"] = json!(thread);
            params["excludeTurns"] = json!(true);
            match self.request("thread/resume", params).await {
                Ok(reply) => (reply, Some(thread), None),
                Err("runtime_thread_missing") => (
                    self.request("thread/start", start).await?,
                    None,
                    Some(thread),
                ),
                Err(error) => return Err(error),
            }
        } else {
            (self.request("thread/start", start).await?, None, None)
        };
        let id = wire_id(&reply["thread"]["id"])?;
        if resumed.is_some_and(|thread| thread != id)
            || reply["sandbox"]["type"] != "readOnly"
            || reply["approvalPolicy"] != "on-request"
            || reply["approvalsReviewer"] != "user"
            || reply["cwd"] != json!(self.cwd)
        {
            return Err("runtime_scope_mismatch");
        }
        let model = wire_id(&reply["model"])?;
        self.thread = Some(id.clone());
        Ok(CodexObservation::Thread {
            id,
            model,
            effort: reply["reasoningEffort"].as_str().map(str::to_owned),
            replaced_thread,
        })
    }
    async fn decision(&mut self, id: &Value, allow: bool) -> Result<(), &'static str> {
        self.cli.send(&json!({"jsonrpc":"2.0","id":id,"result":{"decision":if allow{"accept"}else{"decline"}}})).await.map_err(|_|"runtime_disconnected")
    }
    async fn observe_settled_item(&mut self, id: &str, result: &Value) -> Result<(), &'static str> {
        use crate::progress::{ProgressDecision, ProgressFact, STALLED};
        let Some(started) = self.approved_items.remove(id) else {
            return Ok(());
        };
        if started["type"] != result["type"] {
            return Err("runtime_invalid_frame");
        }
        let (name, args, output) = match result["type"].as_str() {
            Some("commandExecution") => (
                "codex.commandExecution",
                json!({"command":started["command"],"cwd":started["cwd"]}),
                json!({"exitCode":result["exitCode"],"stdout":result["aggregatedOutput"]}),
            ),
            Some("fileChange") => (
                "codex.fileChange",
                json!({"changes":started["changes"]}),
                json!({"changes":result["changes"]}),
            ),
            _ => return Ok(()),
        };
        let status = if result["status"] == "completed" {
            "success"
        } else {
            "failed"
        };
        let fact =
            ProgressFact::settled(name, &args, &json!({"status":status,"output":output}), id);
        let decision = self.progress.settle_round(fact);
        self.transcript
            .as_ref()
            .ok_or("runtime_receipt_required")?
            .record_progress(
                self.attempt.as_ref().ok_or("runtime_invalid_identity")?,
                &self.progress,
                decision,
            )?;
        match decision {
            ProgressDecision::Continue => Ok(()),
            ProgressDecision::Remind => {
                self.request(
                    "turn/steer",
                    json!({"threadId":self.thread,"expectedTurnId":self.turn,
                    "input":[{"type":"text","text":self.progress.reminder()}]}),
                )
                .await?;
                Ok(())
            }
            ProgressDecision::Stalled => Err(STALLED),
        }
    }

    async fn next(&mut self) -> Result<CodexObservation, &'static str> {
        for _ in 0..256 {
            let frame = match self.frames.pop_front() {
                Some(f) => f,
                None => self.frame().await?,
            };
            let method = frame["method"].as_str().ok_or("runtime_invalid_frame")?;
            let p = &frame["params"];
            if method == "account/rateLimits/updated" {
                return Ok(CodexObservation::RateLimits(p["rateLimits"].clone()));
            }
            if method == "thread/started" || method == "turn/started" {
                continue;
            }
            let matches = p["threadId"].as_str() == self.thread.as_deref()
                && self.turn.is_some()
                && p["turnId"].as_str() == self.turn.as_deref();
            if let Some(id) = frame.get("id") {
                if !matches!(
                    method,
                    "item/commandExecution/requestApproval" | "item/fileChange/requestApproval"
                ) {
                    self.cli.send(&json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported callback"}})).await.map_err(|_|"runtime_disconnected")?;
                    continue;
                }
                let item = p["itemId"].as_str().and_then(|key| self.items.remove(key));
                let observed = item.as_ref().is_some_and(|item| match method {
                    "item/commandExecution/requestApproval" => {
                        item["type"] == "commandExecution"
                            && p["command"].is_string()
                            && item["command"] == p["command"]
                            && item["cwd"] == p["cwd"]
                            && p["cwd"] == json!(self.cwd)
                    }
                    _ => {
                        item["type"] == "fileChange"
                            && item["changes"].as_array().is_some_and(|v| !v.is_empty())
                    }
                });
                let unique = self.seen.len() < 512 && self.seen.insert(id.to_string());
                if !matches
                    || !observed
                    || !unique
                    || !p["grantRoot"].is_null()
                    || !p["additionalPermissions"].is_null()
                    || !p["networkApprovalContext"].is_null()
                    || !p["proposedExecpolicyAmendment"].is_null()
                    || !p["proposedNetworkPolicyAmendments"].is_null()
                {
                    self.decision(id, false).await?;
                    continue;
                }
                let ticket = uuid::Uuid::new_v4();
                self.pending = Some(PendingApproval {
                    ticket,
                    rpc_id: id.clone(),
                    deadline: Instant::now() + Duration::from_secs(10),
                    proposed: item.clone().ok_or("runtime_approval_missing")?,
                });
                return Ok(CodexObservation::Approval {
                    ticket,
                    method: method.into(),
                    item: item.unwrap_or_default(),
                    params: p.clone(),
                });
            }
            if method == "turn/completed"
                && p["threadId"].as_str() == self.thread.as_deref()
                && p["turn"]["id"].as_str() == self.turn.as_deref()
                && self.turn.is_some()
            {
                let status = wire_id(&p["turn"]["status"])?;
                if !matches!(status.as_str(), "completed" | "failed" | "interrupted") {
                    return Err("runtime_invalid_frame");
                }
                self.transcript
                    .as_ref()
                    .ok_or("runtime_receipt_required")?
                    .finish(
                        self.attempt.as_ref().ok_or("runtime_invalid_identity")?,
                        &status,
                        self.thread.as_deref().ok_or("runtime_invalid_identity")?,
                    )?;
                self.transcript = None;
                self.turn = None;
                self.items.clear();
                self.approved_items.clear();
                self.seen.clear();
                return Ok(CodexObservation::Completed {
                    attempt: self
                        .attempt
                        .take()
                        .ok_or("runtime_invalid_identity")?
                        .attempt_id,
                    failure: (status == "failed")
                        .then(|| CodexTurnFailure::from_wire(&p["turn"]["error"])),
                    status,
                });
            }
            if !matches {
                continue;
            }
            match method {
                "item/started" | "item/completed" => {
                    let item = &p["item"];
                    let key = wire_id(&item["id"])?;
                    if method == "item/started" {
                        if self.items.len() >= 32 {
                            return Err("runtime_item_limit");
                        }
                        self.items.insert(key, item.clone());
                    } else {
                        self.items.remove(&key);
                        self.observe_settled_item(&key, item).await?;
                    }
                    return Ok(CodexObservation::Item {
                        completed: method == "item/completed",
                        item: item.clone(),
                    });
                }
                "item/agentMessage/delta" => {
                    return Ok(CodexObservation::Delta(
                        p["delta"].as_str().ok_or("runtime_invalid_frame")?.into(),
                    ));
                }
                "item/reasoning/summaryTextDelta" => {
                    return Ok(CodexObservation::ReasoningSummaryDelta {
                        item_id: wire_id(&p["itemId"])?,
                        summary_index: p["summaryIndex"].as_u64().ok_or("runtime_invalid_frame")?,
                        delta: p["delta"].as_str().ok_or("runtime_invalid_frame")?.into(),
                    });
                }
                "item/commandExecution/outputDelta" | "item/fileChange/outputDelta" => {
                    return Ok(CodexObservation::WorkOutputDelta {
                        item_id: wire_id(&p["itemId"])?,
                        kind: if method == "item/commandExecution/outputDelta" {
                            CodexWorkKind::Command
                        } else {
                            CodexWorkKind::FileChange
                        },
                        delta: p["delta"].as_str().ok_or("runtime_invalid_frame")?.into(),
                    });
                }
                "thread/tokenUsage/updated" => {
                    return Ok(CodexObservation::Usage(p["tokenUsage"].clone()));
                }
                _ => (),
            }
        }
        Err("runtime_message_limit")
    }

    async fn operate(&mut self, op: CodexOperation<'_>) -> Result<CodexObservation, &'static str> {
        match op {
            CodexOperation::Open { model, resume } if self.thread.is_none() => {
                self.open(model, resume).await
            }
            CodexOperation::Start {
                identity,
                transcript,
                input,
            } if self.attempt.is_none() && self.thread.is_some() => {
                self.progress = transcript.progress(&identity)?;
                if self.progress.stalled() {
                    return Err(crate::progress::STALLED);
                }
                let input = if self.progress.reminder_pending() {
                    format!("{input}\n\n{}", self.progress.reminder())
                } else {
                    input
                };
                let mut params =
                    json!({"threadId":self.thread,"input":[{"type":"text","text":input}]});
                if let Some(model) = &identity.model {
                    params["model"] = json!(model);
                }
                if let Some(effort) = &identity.effort {
                    params["effort"] = json!(effort);
                }
                transcript.begin(
                    &identity,
                    self.thread.as_deref().ok_or("runtime_invalid_identity")?,
                )?;
                self.transcript = Some(transcript);
                self.attempt = Some(*identity);
                let result = self.request("turn/start", params).await?;
                let id = wire_id(&result["turn"]["id"])?;
                self.turn = Some(id.clone());
                Ok(CodexObservation::Turn(id))
            }
            CodexOperation::Steer(input) if self.turn.is_some() && self.pending.is_none() => {
                self.request("turn/steer",json!({"threadId":self.thread,"expectedTurnId":self.turn,"input":[{"type":"text","text":input}]})).await?;
                Ok(CodexObservation::Ack)
            }
            CodexOperation::Interrupt if self.turn.is_some() => {
                if let Some(p) = self.pending.take() {
                    self.decision(&p.rpc_id, false).await?;
                }
                self.request(
                    "turn/interrupt",
                    json!({"threadId":self.thread,"turnId":self.turn}),
                )
                .await?;
                Ok(CodexObservation::Ack)
            }
            CodexOperation::Next if self.pending.is_none() => self.next().await,
            CodexOperation::Decide {
                ticket,
                approval,
                checkout,
            } => {
                let p = self.pending.take().ok_or("runtime_approval_missing")?;
                let valid = p.ticket == ticket && p.deadline > Instant::now();
                let within_scope = if p.proposed["type"] == "fileChange" {
                    checkout
                        .as_ref()
                        .zip(self.attempt.as_ref())
                        .is_some_and(|(scope, frozen)| scope.covers(frozen, &self.cwd, &p.proposed))
                } else {
                    // Only this inert command has a verified read-only argument
                    // and effect. Arbitrary shell text cannot inherit this grant.
                    p.proposed["command"] == "pwd" && p.proposed["cwd"] == json!(self.cwd)
                };
                let capability = if p.proposed["type"] == "fileChange" {
                    "local.file.edit"
                } else {
                    "local.shell.exec"
                };
                let permitted = approval
                    .zip(self.attempt.as_ref())
                    .is_some_and(|(grant, f)| {
                        super::approval::digest(&p.proposed).is_some_and(|d| {
                            grant.permits(
                                f,
                                p.proposed["id"].as_str().unwrap_or(""),
                                capability,
                                &d,
                            )
                        })
                    });
                let allow = valid && permitted && within_scope && self.approved_items.len() < 32;
                self.decision(&p.rpc_id, allow).await?;
                if allow {
                    self.approved_items
                        .insert(wire_id(&p.proposed["id"])?, p.proposed);
                }
                if !valid {
                    return Err("runtime_approval_expired");
                }
                Ok(CodexObservation::Ack)
            }
            _ => Err("runtime_invalid_transition"),
        }
    }
}
impl<'a> HarnessRuntime<CodexOperation<'a>> for CodexAppServerHarness {
    type Output = Result<CodexObservation, &'static str>;
    async fn drive(&mut self, op: CodexOperation<'a>) -> Self::Output {
        if matches!(op, CodexOperation::Close) {
            if !self.poisoned && self.turn.is_some() {
                let _ = tokio::time::timeout(
                    Duration::from_millis(75),
                    self.operate(CodexOperation::Interrupt),
                )
                .await;
            }
            self.pending.take();
            self.poisoned = true;
            self.cli
                .stop()
                .await
                .map_err(|_| "runtime_stop_unconfirmed")?;
            return Ok(CodexObservation::Ack);
        }
        if self.poisoned {
            return Err("runtime_session_closed");
        }
        let result = tokio::time::timeout(Duration::from_secs(30), self.operate(op))
            .await
            .unwrap_or(Err("runtime_protocol_timeout"));
        if result.is_err() {
            self.pending.take();
            self.poisoned = true;
            self.cli
                .stop()
                .await
                .map_err(|_| "runtime_stop_unconfirmed")?;
            if self.attempt.is_some()
                && result.as_ref().err().copied() != Some(crate::progress::STALLED)
            {
                return Err("runtime_attempt_effect_unknown");
            }
        }
        result
    }
}
