//! Classic Chat + Plan RPC handlers (`classic.*`) delegating execution,
//! tool projection, permission gates, compaction and usage accounting to
//! `peer_runtime::conversation_host::NativeConversationRuntime`.

use crate::{
    RpcPeer,
    classic_streams::{ClassicStreamRegistry, now_epoch_ms},
    external_provider::ExternalRpcProvider,
    protocol::{ExternalCapabilityManifest, RpcError},
    server::ServerContext,
};
use peer_protocol::{LocalAccessLevel, UsageAmounts};
use peer_runtime::{
    CancellationToken,
    conversation_host::{
        AutomationPermissionPolicy, CompactOptions, ConversationEvent, ConversationOutcome,
        ConversationOutput, PreparedConversationOptions,
    },
    model::NativeModel,
    model_catalog::resolve_desktop_model,
    model_config::load_model,
    providers::{CapabilityProvider, RuntimeMode},
    session_host::{LocalPermissionDecision, PermissionInput},
    usage_accounting::UsageSnapshot,
};
use peer_store::ConversationStore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::oneshot;

const MAX_STREAM_TOOL_RESULT_CHARS: usize = 32_768;

#[derive(Clone)]
pub(crate) enum StreamIdRef {
    Fixed(String),
    Shared(Arc<Mutex<String>>),
}

impl StreamIdRef {
    pub(crate) fn current(&self) -> String {
        match self {
            Self::Fixed(id) => id.clone(),
            Self::Shared(cell) => cell.lock().map(|guard| guard.clone()).unwrap_or_default(),
        }
    }
}

pub struct ResolvedTurnModel {
    pub provider_id: String,
    pub effort: String,
    pub model: NativeModel,
}

pub type ModelLoader = Arc<
    dyn Fn(
            PathBuf,
            Option<String>,
            Option<String>,
            bool,
            CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<ResolvedTurnModel, RpcError>> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum RuntimeReminderParam {
    Entry { id: String, content: String },
    Text(String),
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PermissionPolicyParam {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub preset: String,
    #[serde(default)]
    pub allowed_capability_ids: Vec<String>,
    #[serde(default)]
    pub ask_capability_ids: Vec<String>,
    #[serde(default)]
    pub blocked_capability_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigInstructionParam {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub priority: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassicChatSendParams {
    pub conversation_id: String,
    pub stream_id: String,
    pub assistant_message_id: String,
    pub workspace_path: String,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub model_provider_id: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub fast_mode: bool,
    #[serde(default)]
    pub persist_model_selection: bool,
    #[serde(default)]
    pub resume_interrupted_reply: bool,
    #[serde(default)]
    pub runtime_reminders: Vec<RuntimeReminderParam>,
    #[serde(default)]
    pub config_instructions: Option<Vec<ConfigInstructionParam>>,
    #[serde(default)]
    pub context_attachments: Vec<Value>,
    #[serde(default)]
    pub attachment_context: Vec<Value>,
    #[serde(default)]
    pub context_extensions: Vec<Value>,
    #[serde(default)]
    pub permission_policy: Option<PermissionPolicyParam>,
    #[serde(default)]
    pub allowlist: Option<Vec<String>>,
    #[serde(default)]
    pub max_turns: Option<usize>,
}

fn default_mode() -> String {
    "chat".to_owned()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassicChatSendResult {
    pub accepted: bool,
    pub stream_id: String,
    pub conversation_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassicChatAbortParams {
    pub stream_id: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClassicChatReattachParams {
    #[serde(default)]
    pub stream_id: Option<String>,
    #[serde(default)]
    pub conversation_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassicChatCompactParams {
    pub conversation_id: String,
    #[serde(default)]
    pub stream_id: Option<String>,
    #[serde(default)]
    pub workspace_path: Option<String>,
    #[serde(default)]
    pub model_provider_id: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassicPermissionDecideParams {
    pub tool_call_id: String,
    pub decision: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassicAccessSetParams {
    pub access_level: String,
}

pub async fn resolve_default_model(
    data_home: PathBuf,
    model_provider_id: Option<String>,
    effort: Option<String>,
    fast_mode: bool,
    cancel: CancellationToken,
) -> Result<ResolvedTurnModel, RpcError> {
    let resolved = resolve_desktop_model(
        &data_home,
        model_provider_id.as_deref(),
        effort.as_deref(),
        fast_mode,
    )
    .map_err(|err| RpcError::invalid_params(format!("{}: {}", err.code, err.detail)))?;

    let provider_id = resolved.entry.provider_id.clone();
    let resolved_effort = resolved.selection["reasoningEffort"]
        .as_str()
        .unwrap_or("default")
        .to_owned();
    let model = load_model(&data_home, &resolved.selection, &cancel)
        .await
        .map_err(|err| RpcError::internal_error(format!("model_load_failed: {}", err.code)))?;
    Ok(ResolvedTurnModel {
        provider_id,
        effort: resolved_effort,
        model,
    })
}

fn validate_non_empty(value: &str, label: &str) -> Result<(), RpcError> {
    if value.trim().is_empty() || value.len() > 256 {
        return Err(RpcError::invalid_params(format!(
            "{label} must be 1..=256 characters"
        )));
    }
    Ok(())
}

pub async fn handle_send(ctx: &Arc<ServerContext>, params_val: Value) -> Result<Value, RpcError> {
    let params: ClassicChatSendParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid classic.chat.send params: {err}"))
    })?;
    validate_non_empty(&params.conversation_id, "conversationId")?;
    validate_non_empty(&params.stream_id, "streamId")?;
    validate_non_empty(&params.assistant_message_id, "assistantMessageId")?;
    if params.workspace_path.trim().is_empty() {
        return Err(RpcError::invalid_params("workspacePath must not be empty"));
    }

    let mode: RuntimeMode = params
        .mode
        .parse()
        .map_err(|_| RpcError::invalid_params(format!("Unsupported mode: {}", params.mode)))?;
    if !matches!(
        mode,
        RuntimeMode::Chat | RuntimeMode::Plan | RuntimeMode::Goal
    ) {
        return Err(RpcError::invalid_params(format!(
            "classic.chat.send only supports 'chat', 'plan', or 'goal' mode (got {})",
            params.mode
        )));
    }
    if let Some(policy) = params.permission_policy.as_ref() {
        let kind = policy.kind.trim();
        if !kind.is_empty() && kind != "automation" {
            return Err(RpcError::invalid_params(format!(
                "Unsupported permissionPolicy.kind: {kind}"
            )));
        }
    }

    let external_capabilities = ctx.snapshot_external_capabilities()?;
    let stream_cancel = ctx.peer.shutdown_child_token();
    ctx.streams
        .register_stream(
            &params.stream_id,
            &params.conversation_id,
            &params.assistant_message_id,
            stream_cancel.clone(),
        )
        .map_err(|code| RpcError::invalid_params(format!("Cannot start stream: {code}")))?;

    let _ = ctx
        .peer
        .emit::<peer_contract::registry::ChatStreamActiveChanged>(ctx.streams.active_snapshot())
        .await;

    let ctx_bg = Arc::clone(ctx);
    let stream_id = params.stream_id.clone();
    let conversation_id = params.conversation_id.clone();
    ctx.spawn_local_background(move |guard| {
        tokio::task::spawn_local(async move {
            let _guard = guard;
            run_classic_turn(ctx_bg, params, mode, external_capabilities, stream_cancel).await;
        });
    })
    .inspect_err(|_| {
        ctx.streams
            .finish_stream(&stream_id, "error", true, None, None);
    })?;

    serde_json::to_value(ClassicChatSendResult {
        accepted: true,
        stream_id,
        conversation_id,
    })
    .map_err(|err| RpcError::internal_error(err.to_string()))
}

async fn run_classic_turn(
    ctx: Arc<ServerContext>,
    params: ClassicChatSendParams,
    mode: RuntimeMode,
    external_capabilities: Vec<ExternalCapabilityManifest>,
    cancel: CancellationToken,
) {
    let stream_id = params.stream_id.clone();
    let conversation_id = params.conversation_id.clone();
    let workspace = PathBuf::from(&params.workspace_path);

    let model_result = match &ctx.config.model_loader {
        Some(loader) => {
            loader(
                ctx.config.data_home.clone(),
                params.model_provider_id.clone(),
                params.effort.clone(),
                params.fast_mode,
                cancel.clone(),
            )
            .await
        }
        None => {
            resolve_default_model(
                ctx.config.data_home.clone(),
                params.model_provider_id.clone(),
                params.effort.clone(),
                params.fast_mode,
                cancel.clone(),
            )
            .await
        }
    };

    let resolved_model = match model_result {
        Ok(m) => m,
        Err(err) => {
            let cancelled = cancel.is_cancelled();
            if cancelled {
                ctx.streams
                    .finish_stream(&stream_id, "aborted", true, None, None);
                let _ = ctx
                    .peer
                    .emit::<peer_contract::registry::ChatStreamAborted>(
                        peer_contract::events::StreamIdentity {
                            stream_id: stream_id.to_string(),
                            conversation_id: conversation_id.to_string(),
                            started_at: None,
                            stream_revision: None,
                            error: None,
                        },
                    )
                    .await;
            } else {
                ctx.streams
                    .finish_stream(&stream_id, "error", true, None, None);
                let _ = ctx
                    .peer
                    .emit::<peer_contract::registry::ChatStreamError>(
                        peer_contract::events::StreamError {
                            stream_id: stream_id.to_string(),
                            error: err.message.to_string(),
                            conversation_id: Some(conversation_id.to_string()),
                            stream_revision: None,
                            stream_failure: Some(peer_contract::events::StreamFailure {
                                code: err.message.to_string(),
                                retry_after_ms: None,
                            }),
                            usage: None,
                            lifetime_usage: None,
                        },
                    )
                    .await;
            }
            let _ = ctx
                .peer
                .emit::<peer_contract::registry::ChatStreamActiveChanged>(
                    ctx.streams.active_snapshot(),
                )
                .await;
            return;
        }
    };

    let mut extra_providers: Vec<Box<dyn CapabilityProvider>> = vec![Box::new(
        peer_runtime::providers::browser::BrowserProvider::classic_for(&conversation_id),
    )];
    let mut external_capabilities = external_capabilities;
    external_capabilities.retain(|cap| {
        !cap.capability_id.starts_with("local.web.control")
            && peer_protocol::browser::BrowserCapability::from_id(&cap.capability_id).is_none()
            && !peer_protocol::browser::BrowserCapability::ALL
                .iter()
                .any(|c| c.names().0 == cap.alias)
    });
    if !external_capabilities.is_empty() {
        extra_providers.push(Box::new(ExternalRpcProvider::new(
            external_capabilities,
            ctx.peer.clone(),
            workspace.clone(),
        )));
    }

    let reminders: Vec<(String, String)> = params
        .runtime_reminders
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            RuntimeReminderParam::Entry { id, content } => Some((id.clone(), content.clone())),
            RuntimeReminderParam::Text(text) => {
                let trimmed = text.trim();
                (!trimmed.is_empty()).then(|| {
                    (
                        format!("runtime-reminder-{}", index + 1),
                        trimmed.to_owned(),
                    )
                })
            }
        })
        .collect();
    let automation_policy = params.permission_policy.as_ref().and_then(|policy| {
        if policy.kind.trim() != "automation" {
            return None;
        }
        let _ = &policy.ask_capability_ids;
        Some(AutomationPermissionPolicy {
            preset: policy.preset.trim().to_owned(),
            allowed_capability_ids: policy.allowed_capability_ids.clone(),
            blocked_capability_ids: policy.blocked_capability_ids.clone(),
        })
    });
    let config_instructions: Option<
        Vec<peer_runtime::system_context::instructions::ConfigInstruction>,
    > = params.config_instructions.as_ref().map(|items| {
        items
            .iter()
            .map(
                |item| peer_runtime::system_context::instructions::ConfigInstruction {
                    id: item.id.clone(),
                    title: item.title.clone(),
                    content: item.content.clone(),
                    source: item.source.clone(),
                    priority: item.priority,
                },
            )
            .collect()
    });
    let context_attachments = if !params.context_attachments.is_empty() {
        params.context_attachments.as_slice()
    } else {
        params.attachment_context.as_slice()
    };

    let mut permission = RpcPermissionInput {
        stream_id: StreamIdRef::Fixed(stream_id.clone()),
        peer: ctx.peer.clone(),
        streams: ctx.streams.clone(),
    };
    let mut output = RpcConversationOutput {
        stream_id: StreamIdRef::Fixed(stream_id.clone()),
        conversation_id: conversation_id.clone(),
        peer: ctx.peer.clone(),
        streams: ctx.streams.clone(),
    };

    let _ = ctx
        .peer
        .emit::<peer_contract::registry::RuntimeEvent>(peer_contract::events::RuntimeEventPayload {
            r#type: "session.started".into(),
            session_id: stream_id.to_string(),
            conversation_id: Some(conversation_id.to_string()),
            mode: Some(params.mode.clone()),
            workspace_path: Some(params.workspace_path.clone()),
            provider_id: Some(resolved_model.provider_id.clone()),
            model: Some(resolved_model.model.model_id().to_string()),
            effort: Some(resolved_model.effort.clone()),
            snapshot: None,
        })
        .await;

    let exec_result = ctx
        .runtime
        .execute_prepared_interactive(
            PreparedConversationOptions {
                workspace: &workspace,
                conversation_id: &conversation_id,
                stream_id: &stream_id,
                assistant_message_id: &params.assistant_message_id,
                provider_id: &resolved_model.provider_id,
                mode,
                effort: &resolved_model.effort,
                persist_model_selection: params.persist_model_selection,
                resume_interrupted_reply: params.resume_interrupted_reply,
                runtime_reminders: &reminders,
                config_instructions: config_instructions.as_deref(),
                context_attachments,
                context_extensions: &params.context_extensions,
                automation_policy: automation_policy.as_ref(),
                allowlist: params.allowlist.as_deref(),
                max_turns: params.max_turns,
                extra_providers,
            },
            &resolved_model.model,
            &mut permission,
            Some(&mut output),
            &cancel,
        )
        .await;

    match exec_result {
        Ok(outcome) => {
            deliver_terminal_outcome(&ctx, &stream_id, &conversation_id, &cancel, outcome).await
        }
        Err(host_err) => {
            let cancelled = cancel.is_cancelled() || host_err.0 == "CANCELLED";
            if cancelled {
                ctx.streams
                    .finish_stream(&stream_id, "aborted", true, None, None);
                let _ = ctx
                    .peer
                    .emit::<peer_contract::registry::ChatStreamAborted>(
                        peer_contract::events::StreamIdentity {
                            stream_id: stream_id.to_string(),
                            conversation_id: conversation_id.to_string(),
                            started_at: None,
                            stream_revision: None,
                            error: None,
                        },
                    )
                    .await;
            } else {
                ctx.streams
                    .finish_stream(&stream_id, "error", true, None, None);
                let _ = ctx
                    .peer
                    .emit::<peer_contract::registry::ChatStreamError>(
                        peer_contract::events::StreamError {
                            stream_id: stream_id.to_string(),
                            error: host_err.0.to_string(),
                            conversation_id: Some(conversation_id.to_string()),
                            stream_revision: None,
                            stream_failure: Some(peer_contract::events::StreamFailure {
                                code: host_err.0.to_string(),
                                retry_after_ms: None,
                            }),
                            usage: None,
                            lifetime_usage: None,
                        },
                    )
                    .await;
            }
        }
    }

    let _ = ctx
        .peer
        .emit::<peer_contract::registry::ChatStreamActiveChanged>(ctx.streams.active_snapshot())
        .await;
}

async fn deliver_terminal_outcome(
    ctx: &ServerContext,
    stream_id: &str,
    conversation_id: &str,
    cancel: &CancellationToken,
    outcome: ConversationOutcome,
) {
    let usage_json = format_usage_amounts(&outcome.usage.turn_total.amounts);
    let lifetime_usage = outcome.lifetime_usage.clone();

    if let Some(err_code) = outcome.error {
        let cancelled = cancel.is_cancelled() || err_code == "CANCELLED";
        if cancelled {
            ctx.streams
                .finish_stream(stream_id, "aborted", true, Some(usage_json), lifetime_usage);
            let _ = ctx
                .peer
                .emit::<peer_contract::registry::ChatStreamAborted>(
                    peer_contract::events::StreamIdentity {
                        stream_id: stream_id.to_string(),
                        conversation_id: conversation_id.to_string(),
                        started_at: None,
                        stream_revision: None,
                        error: None,
                    },
                )
                .await;
        } else {
            ctx.streams.finish_stream(
                stream_id,
                "error",
                true,
                Some(usage_json.clone()),
                lifetime_usage.clone(),
            );
            let event = peer_contract::events::StreamError {
                stream_id: stream_id.into(),
                conversation_id: Some(conversation_id.into()),
                stream_revision: None,
                error: if outcome.model_error.is_some() {
                    err_code
                } else {
                    outcome.failure_detail.as_deref().unwrap_or(err_code)
                }
                .into(),
                stream_failure: Some(peer_contract::events::StreamFailure {
                    code: err_code.into(),
                    retry_after_ms: outcome
                        .model_error
                        .filter(|err| err.http_status == Some(429))
                        .and_then(|err| err.retry_after_ms),
                }),
                usage: Some(typed_usage(outcome.usage.turn_total.amounts)),
                lifetime_usage: lifetime_usage.and_then(crate::server::event_record),
            };
            let _ = ctx
                .peer
                .emit::<peer_contract::registry::ChatStreamError>(event)
                .await;
        }
        return;
    }

    ctx.streams.finish_stream(
        stream_id,
        "done",
        false,
        Some(usage_json.clone()),
        lifetime_usage.clone(),
    );
    let context_accounting = outcome
        .context_accounting
        .and_then(crate::server::event_record);
    if context_accounting.is_some() {
        let _ = ctx
            .peer
            .emit::<peer_contract::registry::RuntimeEvent>(
                peer_contract::events::RuntimeEventPayload {
                    r#type: "context.accounting".into(),
                    session_id: stream_id.to_string(),
                    conversation_id: Some(conversation_id.to_string()),
                    mode: None,
                    workspace_path: None,
                    provider_id: None,
                    model: None,
                    effort: None,
                    snapshot: context_accounting.clone(),
                },
            )
            .await;
    }
    let event = peer_contract::events::StreamDone {
        stream_id: stream_id.into(),
        conversation_id: Some(conversation_id.into()),
        stream_revision: None,
        message_id: None,
        error: None,
        reason: outcome.stop_reason.map(Into::into),
        context_accounting,
        usage: Some(typed_usage(outcome.usage.turn_total.amounts)),
        lifetime_usage: lifetime_usage.and_then(crate::server::event_record),
    };
    let _ = ctx
        .peer
        .emit::<peer_contract::registry::ChatStreamDone>(event)
        .await;
    crate::task_overview_rpc::emit_changed(
        ctx,
        "chat_done",
        peer_contract::events::TaskChanged {
            conversation_id: Some(conversation_id.into()),
            ..Default::default()
        },
    )
    .await;
}

pub fn handle_compaction_get(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let conv_id = params_val["conversationId"]
        .as_str()
        .or_else(|| params_val["id"].as_str())
        .map(str::trim)
        .unwrap_or("");
    if conv_id.is_empty() {
        return Ok(Value::Null);
    }
    Ok(ctx.streams.get_compaction(conv_id))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartTaskParams {
    #[serde(default, alias = "text")]
    prompt: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    workspace_path: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    model_provider_id: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    fast_mode: bool,
    #[serde(default)]
    preferred_execution_isolation: Option<String>,
    #[serde(default)]
    attachments: Vec<Value>,
    #[serde(default)]
    context_attachments: Vec<Value>,
}

fn resolve_registered_task_workspace(
    data_home: &std::path::Path,
    requested: Option<&str>,
) -> Option<String> {
    let raw = std::fs::read_to_string(data_home.join("settings.json")).ok()?;
    let settings: Value = serde_json::from_str(&raw).ok()?;
    let workspaces = settings["workspaces"].as_array()?;
    let configured: std::collections::HashSet<&str> = workspaces
        .iter()
        .filter_map(|w| w["path"].as_str().filter(|s| !s.is_empty()))
        .collect();
    let active = settings["activeWorkspace"].as_str();
    for candidate in [requested, active].into_iter().flatten() {
        if !candidate.is_empty() && configured.contains(candidate) {
            return Some(candidate.to_owned());
        }
    }
    None
}

pub async fn handle_start_task(
    ctx: &Arc<ServerContext>,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: StartTaskParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid classic.chat.start_task params: {err}"))
    })?;
    let prompt = params.prompt.trim();
    if prompt.is_empty() && params.attachments.is_empty() {
        return Err(RpcError::invalid_params("Task prompt must not be empty"));
    }
    let workspace_path =
        resolve_registered_task_workspace(&ctx.config.data_home, params.workspace_path.as_deref())
            .ok_or_else(|| RpcError::invalid_params("WORKSPACE_NOT_SELECTED"))?;

    let mode = match params.mode.as_deref() {
        Some("plan") => "plan",
        Some("goal") => "goal",
        _ => "chat",
    };
    let store = ConversationStore::new(&ctx.config.data_home);
    let title = params
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(48).collect::<String>())
        .unwrap_or_else(|| {
            let derived: String = prompt.chars().take(48).collect();
            if derived.is_empty() {
                "新任务".to_owned()
            } else {
                derived
            }
        });
    let created = store
        .create_classic_conversation(&json!({
            "title": title,
            "workspacePath": workspace_path,
            "mode": mode,
            "fastMode": params.fast_mode,
            "preferredExecutionIsolation": params.preferred_execution_isolation.as_deref().unwrap_or("none"),
            "modelProviderId": params.model_provider_id,
        }))
        .map_err(|err| RpcError::internal_error(err.code()))?;
    let conv_id = created["id"]
        .as_str()
        .ok_or_else(|| RpcError::internal_error("conversation_create_failed"))?
        .to_owned();

    let user_msg_id = format!("user-{}", uuid::Uuid::new_v4());
    let mut user_msg = json!({
        "id": user_msg_id,
        "role": "user",
        "content": prompt,
    });
    if !params.attachments.is_empty() {
        user_msg["attachments"] = Value::Array(params.attachments.clone());
    }
    store
        .append_classic_message(&conv_id, &user_msg)
        .map_err(|err| RpcError::internal_error(err.code()))?;

    let assistant_msg_id = format!("asst-{}", uuid::Uuid::new_v4());
    store
        .append_classic_message(
            &conv_id,
            &json!({
                "id": assistant_msg_id,
                "role": "assistant",
                "content": "",
            }),
        )
        .map_err(|err| RpcError::internal_error(err.code()))?;

    crate::classic_conversations::emit_conversation_changed(
        ctx,
        &conv_id,
        Some(&workspace_path),
        "created",
    )
    .await;

    let stream_id = format!("stream-{}", uuid::Uuid::new_v4());
    let send_params = json!({
        "conversationId": conv_id,
        "streamId": stream_id,
        "assistantMessageId": assistant_msg_id,
        "workspacePath": workspace_path,
        "mode": mode,
        "modelProviderId": params.model_provider_id,
        "effort": params.effort,
        "fastMode": params.fast_mode,
        "contextAttachments": params.context_attachments,
    });
    let _ = handle_send(ctx, send_params).await?;

    Ok(json!({
        "conversationId": conv_id,
        "streamId": stream_id,
        "assistantMessageId": assistant_msg_id,
        "workspacePath": workspace_path,
    }))
}

pub fn handle_abort(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: ClassicChatAbortParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid classic.chat.abort params: {err}"))
    })?;
    ctx.goals.mark_pause_for_tick_stream(&params.stream_id);
    let aborted = ctx.streams.abort_stream(&params.stream_id).is_some();
    Ok(json!({ "aborted": aborted }))
}

pub fn handle_reattach(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: ClassicChatReattachParams = if params_val.is_null() {
        ClassicChatReattachParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid classic.chat.reattach params: {err}"))
        })?
    };
    Ok(ctx.streams.reattach(
        params.stream_id.as_deref(),
        params.conversation_id.as_deref(),
    ))
}

pub fn handle_list_active(ctx: &ServerContext) -> Result<Value, RpcError> {
    Ok(ctx.streams.list_active())
}

pub fn handle_permission_decide(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: ClassicPermissionDecideParams =
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid classic.permission.decide params: {err}"))
        })?;
    let decision = match params.decision.as_str() {
        "approve" | "approve_once" => LocalPermissionDecision::Approve,
        "approve_session" | "session" => LocalPermissionDecision::ApproveSession,
        "deny" | "denied" => LocalPermissionDecision::Deny,
        "cancel" => LocalPermissionDecision::Cancel,
        other => {
            return Err(RpcError::invalid_params(format!(
                "Invalid permission decision: {other}"
            )));
        }
    };
    let resolved = ctx
        .streams
        .decide_permission(&params.tool_call_id, decision)
        .map_err(RpcError::internal_error)?;
    Ok(json!({ "resolved": resolved }))
}

pub fn handle_access_set(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: ClassicAccessSetParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid classic.access.set params: {err}"))
    })?;
    let level = match params.access_level.as_str() {
        "ask_before_local" | "manual" => LocalAccessLevel::AskBeforeLocal,
        "session_local" => LocalAccessLevel::SessionLocal,
        "restricted_local" => LocalAccessLevel::RestrictedLocal,
        "full_local" | "full" => LocalAccessLevel::FullLocal,
        other => {
            return Err(RpcError::invalid_params(format!(
                "Invalid localAccessLevel: {other}"
            )));
        }
    };
    ctx.access
        .set(level)
        .map_err(|err| RpcError::internal_error(err.0))?;
    ctx.session().set_access_level(level);
    Ok(json!({
        "ok": true,
        "accessLevel": level.as_str(),
    }))
}

pub async fn handle_compact(
    ctx: &Arc<ServerContext>,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: ClassicChatCompactParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid classic.chat.compact params: {err}"))
    })?;
    validate_non_empty(&params.conversation_id, "conversationId")?;

    let stream_id = params
        .stream_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("compact-{}", uuid::Uuid::new_v4()));

    let store = ConversationStore::new(&ctx.config.data_home);
    let meta = store
        .read_metadata(&params.conversation_id)
        .map_err(|err| {
            RpcError::invalid_params(format!("conversation_unavailable: {}", err.code()))
        })?
        .metadata
        .ok_or_else(|| RpcError::invalid_params("conversation_unavailable"))?;

    let mode_str = meta["mode"].as_str().unwrap_or("chat");
    let mode: RuntimeMode = mode_str
        .parse()
        .map_err(|_| RpcError::invalid_params(format!("Unsupported mode: {mode_str}")))?;

    let workspace = params
        .workspace_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| meta["workspacePath"].as_str())
        .ok_or_else(|| RpcError::invalid_params("workspacePath unavailable for compaction"))?;

    let model_provider_id = params
        .model_provider_id
        .or_else(|| meta["modelProviderId"].as_str().map(str::to_owned));
    let effort = params
        .effort
        .or_else(|| meta["effort"].as_str().map(str::to_owned));

    let cancel = ctx.peer.shutdown_child_token();
    let resolved = match &ctx.config.model_loader {
        Some(loader) => {
            loader(
                ctx.config.data_home.clone(),
                model_provider_id,
                effort,
                false,
                cancel.clone(),
            )
            .await?
        }
        None => {
            resolve_default_model(
                ctx.config.data_home.clone(),
                model_provider_id,
                effort,
                false,
                cancel.clone(),
            )
            .await?
        }
    };

    ctx.streams
        .begin_compaction(&params.conversation_id, &stream_id, true);
    let _ = ctx
        .peer
        .emit::<peer_contract::registry::ChatStreamCompaction>(peer_contract::events::Compaction {
            stream_id: stream_id.to_string(),
            conversation_id: params.conversation_id.to_string(),
            stage: "start".to_string(),
            manual: Some(true),
            method: None,
            before_tokens: None,
            after_tokens: None,
            old_message_count: None,
            kept_message_count: None,
            error_code: None,
            message: None,
        })
        .await;

    let (reply_tx, reply_rx) = oneshot::channel();
    let ctx_local = Arc::clone(ctx);
    let conv_id = params.conversation_id.clone();
    let workspace_owned = workspace.to_owned();
    let provider_id_owned = resolved.provider_id.clone();
    let effort_owned = resolved.effort.clone();
    let model_owned = resolved.model;
    let cancel_owned = cancel.clone();

    ctx.dispatch_local(move || {
        tokio::task::spawn_local(async move {
            let outcome = ctx_local
                .runtime
                .compact_conversation(
                    &CompactOptions {
                        workspace: &PathBuf::from(&workspace_owned),
                        conversation_id: &conv_id,
                        resume_from: None,
                        provider_id: &provider_id_owned,
                        mode,
                        effort: &effort_owned,
                        desktop_host: true,
                    },
                    &model_owned,
                    &cancel_owned,
                )
                .await;
            let _ = reply_tx.send(outcome);
        });
    })?;

    let outcome = reply_rx
        .await
        .map_err(|_| RpcError::internal_error("compaction task aborted"))?;

    match outcome {
        Ok(compact) => {
            ctx.streams
                .end_compaction(&params.conversation_id, Some(&stream_id));
            let _ = crate::diagnostics_rpc::record_prompt_snapshot(
                &ctx.config.data_home,
                crate::diagnostics_rpc::PromptRecordInput {
                    conversation_id: Some(params.conversation_id.clone()),
                    stream_id: Some(stream_id.clone()),
                    workspace_path: Some(workspace.to_owned()),
                    provider: None,
                    provider_id: Some(resolved.provider_id.clone()),
                    model: None,
                    mode: Some(mode_str.to_owned()),
                    effort: Some(resolved.effort.clone()),
                    baseline_reason: Some("manual_compact".to_owned()),
                    context_epoch_id: None,
                    rendered_text: None,
                    section_refs: vec!["manual_compact".to_owned()],
                    context_payload: None,
                },
            );
            let (before_tokens, after_tokens) =
                read_compaction_token_counts(&store, &params.conversation_id);
            let _ = ctx
                .peer
                .emit::<peer_contract::registry::ChatStreamCompaction>(
                    peer_contract::events::Compaction {
                        stream_id: stream_id.to_string(),
                        conversation_id: params.conversation_id.to_string(),
                        stage: "done".to_string(),
                        manual: None,
                        method: Some(compact.method.to_string()),
                        before_tokens: Some(before_tokens),
                        after_tokens: Some(after_tokens),
                        old_message_count: Some(compact.original_message_count as u64),
                        kept_message_count: Some(1),
                        error_code: None,
                        message: None,
                    },
                )
                .await;
            Ok(json!({
                "compacted": true,
                "method": compact.method,
                "originalMessageCount": compact.original_message_count,
            }))
        }
        Err(err) if err.0 == "native_compaction_no_user" => {
            ctx.streams
                .end_compaction(&params.conversation_id, Some(&stream_id));
            let _ = ctx
                .peer
                .emit::<peer_contract::registry::ChatStreamCompaction>(
                    peer_contract::events::Compaction {
                        stream_id: stream_id.to_string(),
                        conversation_id: params.conversation_id.to_string(),
                        stage: "idle".to_string(),
                        manual: None,
                        method: None,
                        before_tokens: None,
                        after_tokens: None,
                        old_message_count: None,
                        kept_message_count: None,
                        error_code: None,
                        message: None,
                    },
                )
                .await;
            Ok(json!({ "compacted": false }))
        }
        Err(err) => {
            ctx.streams
                .fail_compaction(&params.conversation_id, &stream_id, err.0, err.0, None);
            let _ = ctx
                .peer
                .emit::<peer_contract::registry::ChatStreamCompaction>(
                    peer_contract::events::Compaction {
                        stream_id: stream_id.to_string(),
                        conversation_id: params.conversation_id.to_string(),
                        stage: "failed".to_string(),
                        manual: None,
                        method: None,
                        before_tokens: None,
                        after_tokens: None,
                        old_message_count: None,
                        kept_message_count: None,
                        error_code: Some(err.0.to_string()),
                        message: Some(err.0.to_string()),
                    },
                )
                .await;
            Err(RpcError::internal_error(err.0))
        }
    }
}

fn read_compaction_token_counts(store: &ConversationStore, conversation_id: &str) -> (u64, u64) {
    let Ok(snapshot) = store.read_committed(conversation_id, None, 8 * 1024 * 1024) else {
        return (0, 0);
    };
    let before = snapshot
        .history
        .messages
        .iter()
        .rev()
        .find_map(|msg| {
            msg.get("_compaction")
                .or_else(|| msg.get("compaction"))
                .and_then(|c| c.get("beforeTokens"))
                .and_then(Value::as_u64)
        })
        .unwrap_or(0);
    let summary_len = snapshot
        .history
        .messages
        .iter()
        .rev()
        .find(|msg| msg.get("_compaction").is_some() || msg.get("compaction").is_some())
        .and_then(|msg| msg["content"].as_str())
        .map_or(0, str::len);
    let after = store
        .read_metadata(conversation_id)
        .ok()
        .and_then(|m| m.metadata)
        .and_then(|v| {
            v["contextSnapshot"]["authoritativeInputTokens"]
                .as_u64()
                .or_else(|| v["contextSnapshot"]["estimatedInputTokens"].as_u64())
        })
        .unwrap_or((summary_len / 4) as u64);
    (before, after)
}

pub(crate) struct RpcPermissionInput {
    pub(crate) stream_id: StreamIdRef,
    pub(crate) peer: RpcPeer,
    pub(crate) streams: ClassicStreamRegistry,
}

impl PermissionInput for RpcPermissionInput {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        Box::pin(async move {
            let stream_id = self.stream_id.current();
            if stream_id.is_empty() {
                return LocalPermissionDecision::Unavailable;
            }
            let tool_call_id = prompt["toolCallId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("perm-{}", uuid::Uuid::new_v4()));
            let capability_id = prompt["capabilityId"]
                .as_str()
                .unwrap_or("local.capability");
            let display_name = prompt["tool"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(capability_id);
            let reason = prompt["reason"]
                .as_str()
                .unwrap_or("This action needs your approval before local execution.");
            let risk_level = prompt["riskLevel"].as_str().unwrap_or("L3_external_write");
            let data_level = if risk_level == "L1_local_read" {
                "D1_internal"
            } else {
                "D2_sensitive"
            };
            let arguments = prompt["arguments"].clone();
            let arguments_preview = build_arguments_preview(&arguments, reason);
            let requested_at = prompt["approval"]["createdAt"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(peer_runtime::capability::now);
            let deadline_at = prompt["approval"]["deadlineAt"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            let call = peer_contract::events::ToolIdentity {
                tool_call_id: Some(tool_call_id.clone()),
                capability_id: Some(capability_id.to_owned()),
                display_name: Some(display_name.to_owned()),
                reason: Some(reason.into()),
                arguments: Some(peer_contract::RawVendorPayload(
                    serde_json::value::to_raw_value(&arguments).expect("JSON arguments"),
                )),
                arguments_preview: Some(peer_contract::RawVendorPayload(
                    serde_json::value::to_raw_value(&arguments_preview).expect("JSON preview"),
                )),
                risk_level: Some(risk_level.into()),
                data_level: Some(data_level.into()),
                requested_at: Some(requested_at),
                tool: None,
                name: None,
            };
            let (tx, rx) = oneshot::channel();
            self.streams
                .register_permission_waiter(&stream_id, &tool_call_id, json!(&call), tx);
            let notif = peer_contract::events::PermissionRequest {
                stream_id: stream_id.clone(),
                call,
                deadline_at,
            };
            if self
                .peer
                .emit::<peer_contract::registry::ChatStreamPermissionRequest>(notif)
                .await
                .is_err()
            {
                self.streams
                    .clear_permission_waiter(&stream_id, &tool_call_id);
                return LocalPermissionDecision::Unavailable;
            }

            let decision = tokio::select! {
                biased;
                _ = cancel.cancelled() => LocalPermissionDecision::Cancel,
                _ = tokio::time::sleep(Duration::from_secs(300)) => LocalPermissionDecision::Timeout,
                res = rx => res.unwrap_or(LocalPermissionDecision::Cancel),
            };
            self.streams
                .clear_permission_waiter(&stream_id, &tool_call_id);
            decision
        })
    }
}

fn build_arguments_preview(arguments: &Value, reason: &str) -> Value {
    if let Some(cmd) = arguments.get("command").and_then(Value::as_str) {
        return json!({
            "command": cmd,
            "cwd": arguments.get("cwd").cloned().unwrap_or(Value::Null),
            "reason": reason,
        });
    }
    if let Some(path) = arguments.get("path").and_then(Value::as_str) {
        return json!({
            "path": path,
            "reason": reason,
        });
    }
    arguments.clone()
}

pub(crate) struct RpcConversationOutput {
    pub(crate) stream_id: StreamIdRef,
    pub(crate) conversation_id: String,
    pub(crate) peer: RpcPeer,
    pub(crate) streams: ClassicStreamRegistry,
}

impl RpcConversationOutput {
    fn stream_revision(&self, id: &str) -> Option<u64> {
        (id.starts_with("worker-") || id.starts_with("external-worker-"))
            .then(|| self.streams.revision(id))
            .flatten()
    }
}

impl ConversationOutput for RpcConversationOutput {
    fn publish<'a>(
        &'a mut self,
        event: ConversationEvent<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<(), peer_runtime::capability::CapabilityError>> + 'a>>
    {
        Box::pin(async move {
            let stream_id = self.stream_id.current();
            if stream_id.is_empty() {
                return Ok(());
            }
            match event {
                ConversationEvent::Started { .. } | ConversationEvent::AssistantText(_) => {}
                ConversationEvent::ThinkingDelta(content) => {
                    if let Some((_rev, accepted)) =
                        self.streams
                            .append_thinking_delta(&stream_id, content, "reasoning")
                    {
                        let _ = self
                            .peer
                            .emit::<peer_contract::registry::ChatStreamThinking>(
                                peer_contract::events::TextDelta {
                                    stream_id: stream_id.clone(),
                                    content: accepted.to_string(),
                                    conversation_id: Some(self.conversation_id.clone()),
                                    stream_revision: self.stream_revision(&stream_id),
                                    kind: Some("reasoning".into()),
                                    reset_preview: None,
                                },
                            )
                            .await;
                    }
                }
                ConversationEvent::AssistantDelta(content) => {
                    if let Some((_rev, accepted)) =
                        self.streams.append_text_delta(&stream_id, content)
                    {
                        let _ = self
                            .peer
                            .emit::<peer_contract::registry::ChatStreamDelta>(
                                peer_contract::events::TextDelta {
                                    stream_id: stream_id.clone(),
                                    content: accepted.to_string(),
                                    conversation_id: Some(self.conversation_id.clone()),
                                    stream_revision: self.stream_revision(&stream_id),
                                    kind: None,
                                    reset_preview: None,
                                },
                            )
                            .await;
                    }
                }
                ConversationEvent::ToolPrepared {
                    call_id,
                    tool,
                    arguments,
                } => {
                    let started_at_ms = self
                        .streams
                        .record_tool_prepared(&stream_id, call_id, tool, tool, arguments);
                    let _ = self
                        .peer
                        .emit::<peer_contract::registry::ChatStreamToolCall>(
                            peer_contract::events::ToolCall {
                                stream_id: stream_id.clone(),
                                tool_call_id: call_id.into(),
                                display_name: tool.into(),
                                tool: tool.into(),
                                started_at_ms,
                                conversation_id: Some(self.conversation_id.clone()),
                                stream_revision: self.stream_revision(&stream_id),
                                args: serde_json::value::to_raw_value(arguments)
                                    .ok()
                                    .map(peer_contract::RawVendorPayload),
                            },
                        )
                        .await;
                }
                ConversationEvent::PermissionSettled {
                    call_id,
                    granted,
                    reason,
                } => {
                    self.streams.clear_permission_waiter(&stream_id, call_id);
                    let _ = self
                        .peer
                        .emit::<peer_contract::registry::ChatStreamPermissionSettled>(
                            peer_contract::events::PermissionSettled {
                                stream_id: stream_id.clone(),
                                tool_call_ids: vec![call_id.into()],
                                granted,
                                conversation_id: Some(self.conversation_id.clone()),
                                stream_revision: self.stream_revision(&stream_id),
                                reason: Some(reason.into()),
                            },
                        )
                        .await;
                }
                ConversationEvent::ToolSettled {
                    call_id,
                    result,
                    evidence_ref,
                } => {
                    let stream_result = format_tool_result_for_stream(result);
                    let (started_at_ms, ended_at_ms, duration_ms) = self
                        .streams
                        .record_tool_settled(&stream_id, call_id, &stream_result);
                    let payload = peer_contract::events::ToolResult {
                        stream_id: stream_id.clone(),
                        tool_call_id: call_id.into(),
                        ended_at_ms,
                        conversation_id: Some(self.conversation_id.clone()),
                        stream_revision: self.stream_revision(&stream_id),
                        result: Some(stream_result),
                        started_at_ms,
                        duration_ms,
                        evidence_refs: evidence_ref.map(|v| vec![v.to_owned()]),
                    };
                    let _ = self
                        .peer
                        .emit::<peer_contract::registry::ChatStreamToolResult>(payload)
                        .await;
                }
                ConversationEvent::Usage(snapshot) => {
                    let usage_json = format_usage_snapshot(snapshot);
                    self.streams.record_usage(&stream_id, usage_json.clone());
                    let _ = self
                        .peer
                        .emit::<peer_contract::registry::ChatStreamUsage>(
                            peer_contract::events::StreamUsage {
                                stream_id: stream_id.clone(),
                                usage: typed_usage(snapshot.turn_total.amounts.clone()),
                                conversation_id: Some(self.conversation_id.clone()),
                                stream_revision: self.stream_revision(&stream_id),
                            },
                        )
                        .await;
                }
            }
            Ok(())
        })
    }
}

fn typed_usage(amounts: UsageAmounts) -> peer_contract::events::TokenTotals {
    peer_contract::events::TokenTotals {
        input_tokens: Some(amounts.input_tokens.into()),
        output_tokens: Some(amounts.output_tokens.into()),
        cache_write_tokens: Some(amounts.cache_write_tokens.into()),
        cache_read_tokens: Some(amounts.cache_read_tokens.into()),
        total_tokens: Some(amounts.total_tokens.into()),
    }
}
pub(crate) fn format_usage_amounts(amounts: &UsageAmounts) -> Value {
    json!({
        "inputTokens": amounts.input_tokens,
        "outputTokens": amounts.output_tokens,
        "cacheWriteTokens": amounts.cache_write_tokens,
        "cacheReadTokens": amounts.cache_read_tokens,
        "totalTokens": amounts.total_tokens,
    })
}

pub(crate) fn format_usage_snapshot(snapshot: &UsageSnapshot) -> Value {
    format_usage_amounts(&snapshot.turn_total.amounts)
}

fn format_tool_result_for_stream(result: &Value) -> String {
    let raw = match result {
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| "{}".to_owned()),
    };
    if raw.chars().count() <= MAX_STREAM_TOOL_RESULT_CHARS {
        return raw;
    }
    let truncated: String = raw.chars().take(MAX_STREAM_TOOL_RESULT_CHARS).collect();
    format!(
        "{truncated}… [truncated at {MAX_STREAM_TOOL_RESULT_CHARS} chars at {}ms]",
        now_epoch_ms()
    )
}

/// Delegated runs own their stream lifecycle. Started only supplies a conversation
/// identity, so each continuation receives a fresh presentation stream.
pub(crate) struct WorkerConversationOutput {
    rpc: RpcConversationOutput,
    cancel: CancellationToken,
    assistant_message_id: Option<String>,
    turn_id: Option<String>,
}

impl WorkerConversationOutput {
    pub(crate) fn new(
        peer: RpcPeer,
        streams: ClassicStreamRegistry,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            rpc: RpcConversationOutput {
                peer,
                streams,
                stream_id: StreamIdRef::Fixed(String::new()),
                conversation_id: String::new(),
            },
            cancel,
            assistant_message_id: None,
            turn_id: None,
        }
    }

    async fn active_changed(&self, id: &str) {
        let mut snapshot = self.rpc.streams.active_snapshot();
        snapshot.stream_id = Some(id.to_owned());
        snapshot.conversation_id = Some(self.rpc.conversation_id.clone());
        let _ = self
            .rpc
            .peer
            .emit::<peer_contract::registry::ChatStreamActiveChanged>(snapshot)
            .await;
    }

    pub(crate) async fn finish(&mut self, error: Option<&str>) {
        let id = self.rpc.stream_id.current();
        if id.is_empty() {
            return;
        }
        let status = if self.cancel.is_cancelled() || error == Some("CANCELLED") {
            "aborted"
        } else if error.is_some() {
            "error"
        } else {
            "done"
        };
        let stream_failure = match status {
            "aborted" => Some(json!({"code": "CANCELLED", "causeCode": "CANCELLED"})),
            "error" => error
                .filter(|c| !c.trim().is_empty())
                .map(|c| json!({"code": c, "causeCode": c})),
            _ => None,
        };
        self.rpc.streams.set_stream_failure(&id, stream_failure);
        self.rpc
            .streams
            .finish_stream(&id, status, status != "done", None, None);
        self.rpc.stream_id = StreamIdRef::Fixed(String::new());
        let conversation_id = self.rpc.conversation_id.clone();
        let stream_revision = self.rpc.stream_revision(&id);
        let _ = match status {
            "aborted" => {
                self.rpc
                    .peer
                    .emit::<peer_contract::registry::ChatStreamAborted>(
                        peer_contract::events::StreamIdentity {
                            stream_id: id.clone(),
                            conversation_id,
                            started_at: None,
                            stream_revision,
                            error: error.map(str::to_owned),
                        },
                    )
                    .await
            }
            "error" => {
                self.rpc
                    .peer
                    .emit::<peer_contract::registry::ChatStreamError>(
                        peer_contract::events::StreamError {
                            stream_id: id.clone(),
                            conversation_id: Some(conversation_id),
                            stream_revision,
                            error: error.unwrap_or_default().into(),
                            stream_failure: None,
                            usage: None,
                            lifetime_usage: None,
                        },
                    )
                    .await
            }
            _ => {
                self.rpc
                    .peer
                    .emit::<peer_contract::registry::ChatStreamDone>(
                        peer_contract::events::StreamDone {
                            stream_id: id.clone(),
                            conversation_id: Some(conversation_id),
                            stream_revision,
                            message_id: None,
                            error: None,
                            reason: None,
                            usage: None,
                            lifetime_usage: None,
                            context_accounting: None,
                        },
                    )
                    .await
            }
        };
        self.active_changed(&id).await;
    }
}

impl Drop for WorkerConversationOutput {
    fn drop(&mut self) {
        let id = self.rpc.stream_id.current();
        if !id.is_empty() {
            let cause = peer_state_kernel::CancelCause::StreamDropped.code();
            self.rpc
                .streams
                .set_stream_failure(&id, Some(json!({"code": cause, "causeCode": cause})));
            self.rpc
                .streams
                .finish_stream(&id, "aborted", true, None, None);
        }
    }
}

impl ConversationOutput for WorkerConversationOutput {
    fn worker_timing(
        &mut self,
        timing: peer_contract::reply_trace::WorkerTiming,
        tool: Option<peer_runtime::conversation_host::WorkerToolTime>,
    ) {
        self.rpc
            .streams
            .record_worker_timing(&self.rpc.stream_id.current(), timing, tool);
    }

    fn bind_message(&mut self, assistant_message_id: &str, turn_id: Option<&str>) {
        if !assistant_message_id.is_empty() {
            self.assistant_message_id = Some(assistant_message_id.to_owned());
        }
        if let Some(turn) = turn_id.filter(|s| !s.is_empty()) {
            self.turn_id = Some(turn.to_owned());
        }
        let id = self.rpc.stream_id.current();
        if !id.is_empty() {
            self.rpc.streams.set_stream_identity(
                &id,
                self.assistant_message_id.as_deref(),
                self.turn_id.as_deref(),
            );
        }
    }

    fn publish<'a>(
        &'a mut self,
        event: ConversationEvent<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<(), peer_runtime::capability::CapabilityError>> + 'a>>
    {
        Box::pin(async move {
            if let ConversationEvent::Started { conversation_id } = event {
                self.finish(None).await;
                // Keep `streamId` prefixed with `"worker-"` for reattach & revision
                // compatibility while keeping `assistantMessageId` equal to the
                // pre-allocated immutable message identity (ADR 172 §3.1).
                let msg_id = self
                    .assistant_message_id
                    .clone()
                    .unwrap_or_else(|| format!("worker-{}", uuid::Uuid::new_v4()));
                let id = if msg_id.starts_with("worker-") {
                    msg_id.clone()
                } else {
                    format!("worker-{msg_id}")
                };
                self.rpc
                    .streams
                    .register_stream(&id, conversation_id, &msg_id, self.cancel.clone())
                    .map_err(peer_runtime::capability::CapabilityError)?;
                if self.turn_id.is_some() {
                    self.rpc.streams.set_stream_identity(
                        &id,
                        Some(&msg_id),
                        self.turn_id.as_deref(),
                    );
                }
                self.rpc.stream_id = StreamIdRef::Fixed(id.clone());
                self.rpc.conversation_id = conversation_id.to_owned();
                self.active_changed(&id).await;
                return Ok(());
            }
            self.rpc.publish(event).await
        })
    }

    fn model_retry<'a>(
        &'a mut self,
        _notice: peer_runtime::model::ModelRetryNotice,
    ) -> Pin<Box<dyn Future<Output = Result<bool, peer_runtime::capability::CapabilityError>> + 'a>>
    {
        Box::pin(async move {
            let id = self.rpc.stream_id.current();
            if id.is_empty() {
                return Ok(false);
            }
            self.rpc.streams.reset_preview(&id);
            let _ = self
                .rpc
                .peer
                .emit::<peer_contract::registry::ChatStreamDelta>(
                    peer_contract::events::TextDelta {
                        stream_id: id.clone(),
                        content: String::new(),
                        conversation_id: Some(self.rpc.conversation_id.clone()),
                        stream_revision: self.rpc.stream_revision(&id),
                        kind: None,
                        reset_preview: Some(true),
                    },
                )
                .await;
            Ok(true)
        })
    }
}

#[cfg(test)]
mod r44_worker_stream_prefix_tests {
    use super::*;

    #[tokio::test]
    async fn bound_worker_message_id_preserves_worker_stream_prefix_and_single_bubble_id() {
        let streams = ClassicStreamRegistry::new();
        let peer = RpcPeer::test_noop();
        let cancel = CancellationToken::new();
        let mut out = WorkerConversationOutput::new(peer, streams.clone(), cancel);
        out.bind_message("external-worker-a1", Some("turn-1"));
        out.publish(ConversationEvent::Started {
            conversation_id: "conv-r44",
        })
        .await
        .unwrap();
        let snap = streams.reattach(None, Some("conv-r44"));
        assert_eq!(snap["streamId"], "worker-external-worker-a1");
        assert_eq!(snap["assistantMessageId"], "external-worker-a1");
        assert_eq!(snap["turnId"], "turn-1");
        out.finish(None).await;

        let cancel2 = CancellationToken::new();
        let mut builtin =
            WorkerConversationOutput::new(RpcPeer::test_noop(), streams.clone(), cancel2);
        builtin.bind_message("msg-peer-builtin-1", Some("turn-2"));
        builtin
            .publish(ConversationEvent::Started {
                conversation_id: "conv-builtin",
            })
            .await
            .unwrap();
        let snap2 = streams.reattach(None, Some("conv-builtin"));
        assert_eq!(snap2["streamId"], "worker-msg-peer-builtin-1");
        assert_eq!(snap2["assistantMessageId"], "msg-peer-builtin-1");
        assert_eq!(snap2["turnId"], "turn-2");
        builtin.finish(None).await;
    }
}
