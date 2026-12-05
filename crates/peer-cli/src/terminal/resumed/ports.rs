//! Bounded presentation and a one-shot reply for each live Host permission.
use peer_runtime::{
    CancellationToken,
    capability::CapabilityError,
    conversation_host::{ConversationEvent, ConversationOutput},
    session_host::{LocalPermissionDecision, PermissionInput},
};
use serde_json::{Value, json};
use std::{future::Future, pin::Pin};
use tokio::sync::{mpsc, oneshot, watch};

const MAX_PREVIEW: usize = 8192;
const MAX_APPROVAL: usize = 8192;
const STREAM_PREFIX: &str = "Peer  ";
const STREAM_TRUNCATED: &str = "Peer  ［较早的流式正文已折叠］ ";

const THINKING_TRUNCATED: &str = "… ";

#[derive(Default)]
pub(in crate::terminal) struct Display {
    pub accepted: bool,
    pub revision: usize,
    pub delta_revision: usize,
    pub live: String,
    pub live_thinking: String,
    pub notice: Option<&'static str>,
    pub conversation_id: Option<String>,
    truncated: bool,
    thinking_truncated: bool,
}

fn push_live_chunk(
    buf: &mut String,
    truncated: &mut bool,
    text: &str,
    initial_prefix: &str,
    truncated_prefix: &str,
) {
    let max = MAX_PREVIEW.saturating_sub(truncated_prefix.len());
    let start = next_boundary(text, text.len().saturating_sub(max));
    let clean = peer_tui::terminal_text(&text[start..]);
    if buf.is_empty() && !initial_prefix.is_empty() {
        buf.push_str(initial_prefix);
    }
    if start != 0 || buf.len() + clean.len() > MAX_PREVIEW {
        let prefix = if *truncated {
            truncated_prefix
        } else {
            initial_prefix
        };
        let remove = (buf.len() + clean.len() + truncated_prefix.len())
            .saturating_sub(MAX_PREVIEW + prefix.len());
        let end = next_boundary(buf, (prefix.len() + remove).min(buf.len()));
        buf.replace_range(..end, truncated_prefix);
        *truncated = true;
    }
    buf.push_str(&clean);
}

pub(in crate::terminal) struct OutputPort(pub watch::Sender<Display>);
impl ConversationOutput for OutputPort {
    fn publish<'a>(
        &'a mut self,
        event: ConversationEvent<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<(), CapabilityError>> + 'a>> {
        Box::pin(async move {
            self.0.send_modify(|display| match event {
                ConversationEvent::ThinkingDelta(text) => {
                    push_live_chunk(
                        &mut display.live_thinking,
                        &mut display.thinking_truncated,
                        text,
                        "",
                        THINKING_TRUNCATED,
                    );
                    display.delta_revision += 1;
                }
                ConversationEvent::AssistantDelta(text) => {
                    push_live_chunk(
                        &mut display.live,
                        &mut display.truncated,
                        text,
                        STREAM_PREFIX,
                        STREAM_TRUNCATED,
                    );
                    display.delta_revision += 1;
                }
                ConversationEvent::Started { conversation_id } => {
                    display.accepted = true;
                    display.conversation_id = Some(conversation_id.to_owned());
                    display.revision += 1;
                }
                ConversationEvent::AssistantText(_) | ConversationEvent::ToolPrepared { .. } => {
                    display.live.clear();
                    display.live_thinking.clear();
                    display.truncated = false;
                    display.thinking_truncated = false;
                    display.revision += 1;
                }
                ConversationEvent::ToolSettled { .. } => {
                    display.revision += 1;
                }
                ConversationEvent::PermissionSettled { .. } | ConversationEvent::Usage(_) => {}
            });
            Ok(())
        })
    }
}

pub(in crate::terminal) struct Approval {
    pub text: String,
    pub card: peer_tui::ApprovalCard,
    pub row: Value,
    pub operation: String,
    pub selected: usize,
    pub reply: oneshot::Sender<LocalPermissionDecision>,
    pub scroll: usize,
    pub shown_at: Option<(u16, u16)>,
    pub turn_id: Option<String>,
    pub workspace_id: Option<String>,
    pub project_review: Option<peer_tui::frost::ProjectCreationReview>,
    pub allows_task: bool,
}
impl Approval {
    pub fn allows_persistent(&self) -> bool {
        self.row["allowedDecisions"]
            .as_array()
            .is_some_and(|ds| ds.iter().any(|d| d == "allow_always"))
            && self.row["suggestedRuleScope"].is_object()
    }

    pub fn expired(&self) -> bool {
        self.reply.is_closed()
    }
}

pub(in crate::terminal) fn build_approval_card(
    tool: &str,
    prompt: &Value,
) -> peer_tui::ApprovalCard {
    let cap = prompt["capabilityId"]
        .as_str()
        .or_else(|| prompt["approval"]["capabilityId"].as_str())
        .or_else(|| prompt["scopes"][0]["capabilityId"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let action = match cap {
        Some(c) if c != tool => format!("{tool} ({c})"),
        _ => tool.to_owned(),
    };
    let review: Value = prompt["approvalReview"]
        .as_str()
        .and_then(|review| serde_json::from_str(review).ok())
        .unwrap_or_default();
    let raw_location = review["arguments"]["cwd"]
        .as_str()
        .or_else(|| prompt["scopes"][0]["path"].as_str())
        .or_else(|| prompt["workspacePath"].as_str())
        .or_else(|| prompt["scopes"][0]["workspacePath"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Current workspace");
    let location = if raw_location.starts_with("/Users/") || raw_location.starts_with("/home/") {
        peer_tui::compact_workspace_path(raw_location)
    } else {
        raw_location.to_owned()
    };
    let reason = prompt["reason"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("This action needs your approval before local execution.");
    let risk = prompt["riskLevel"]
        .as_str()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "runtime governed".to_owned());
    let arguments = review.get("arguments").unwrap_or(&prompt["arguments"]);
    let raw_args = if arguments.is_null() {
        "No arguments".to_owned()
    } else if let Some(s) = arguments.as_str() {
        s.to_owned()
    } else {
        serde_json::to_string(arguments).unwrap_or_else(|_| "No arguments".to_owned())
    };
    let single_line = raw_args.split_whitespace().collect::<Vec<_>>().join(" ");
    let compact_args = if single_line.is_empty() {
        "No arguments".to_owned()
    } else {
        compact_bounded_text(&single_line, 240)
    };
    peer_tui::ApprovalCard {
        action: peer_tui::terminal_text(&action),
        location: peer_tui::terminal_text(&location),
        reason: peer_tui::terminal_text(reason),
        risk: peer_tui::terminal_text(&risk),
        arguments: peer_tui::terminal_text(&compact_args),
        once_only: prompt["allowedDecisions"]
            .as_array()
            .is_some_and(|choices| !choices.iter().any(|choice| choice == "allow_task"))
            || peer_store::ApprovalStore::is_project_turn(&prompt["approval"])
            || cap
                .and_then(peer_protocol::browser::BrowserCapability::from_id)
                .is_some(),
    }
}

fn project_creation_review(scope: &Value) -> Option<peer_tui::frost::ProjectCreationReview> {
    use peer_tui::frost::{ProjectCreationAvatar, ProjectCreationReview};
    if scope["kind"] != "project_bot_creation" || scope["localAccessLevel"] != "ask_before_local" {
        return None;
    }
    let path = scope["path"]
        .as_str()
        .filter(|path| std::path::Path::new(path).is_absolute())?;
    let name = scope["displayName"]
        .as_str()
        .filter(|name| !name.is_empty())?;
    let managed = match scope["mode"].as_str()? {
        "managed" => true,
        "bind" => false,
        _ => return None,
    };
    let avatar = &scope["avatar"];
    let part = |key| avatar[key].as_str().map(str::to_owned);
    let avatar = match avatar["kind"].as_str()? {
        "image" => ProjectCreationAvatar::CustomImage,
        "generated"
            if avatar["shape"] == "star"
                && avatar["color"] == "#6474e5"
                && avatar["variant"] == 0
                && avatar["head"] == "none"
                && avatar["neck"] == "moon"
                && avatar["backdrop"] == true =>
        {
            ProjectCreationAvatar::Default
        }
        "generated" => ProjectCreationAvatar::Generated {
            shape: part("shape")?,
            color: part("color")?,
            head: part("head").unwrap_or_else(|| "none".to_owned()),
            neck: part("neck").unwrap_or_else(|| "none".to_owned()),
        },
        _ => return None,
    };
    Some(ProjectCreationReview {
        managed,
        path: path.to_owned(),
        name: name.to_owned(),
        avatar,
    })
}

pub(in crate::terminal) struct PermissionPort {
    pub requests: mpsc::Sender<Approval>,
    pub display: watch::Sender<Display>,
}
impl PermissionInput for PermissionPort {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        Box::pin(async move {
            use LocalPermissionDecision::{Cancel, Deny};
            if cancel.is_cancelled() {
                return Cancel;
            }
            let (Some(tool), Some(call)) = (prompt["tool"].as_str(), prompt["toolCallId"].as_str())
            else {
                return Deny;
            };
            let card = build_approval_card(tool, &prompt);
            let project_review = if tool == "create_project_bot" {
                let Some(review) =
                    project_creation_review(&prompt["scopes"][0]).filter(|_| card.once_only)
                else {
                    return Deny;
                };
                Some(review)
            } else {
                None
            };
            let text = if project_review.is_some() {
                String::new()
            } else {
                let review = prompt["approvalReview"].as_str();
                if review.is_none() && prompt["allowedDecisions"].is_array() {
                    self.display.send_modify(|display| {
                        display.notice = Some("授权详情无法完整安全显示，本次调用已拒绝。");
                    });
                    return Deny;
                }
                let mut details = review
                    .and_then(|review| serde_json::from_str::<Value>(review).ok())
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({"arguments":prompt["arguments"]}));
                details["scopes"] = prompt["scopes"].clone();
                details["executionResourceScopes"] = prompt["executionResourceScopes"].clone();
                details["suggestedRuleScope"] = prompt["approval"]["suggestedRuleScope"].clone();
                details["policyRevision"] = prompt["approval"]["policyRevision"].clone();
                let Ok(details) = serde_json::to_string_pretty(&details) else {
                    return Deny;
                };
                format!("本地授权请求 · {tool}\n调用 {call}\n{details}")
            };
            if text.len() > MAX_APPROVAL || peer_tui::terminal_text(&text) != text {
                self.display.send_modify(|display| {
                    display.notice = Some("授权详情无法完整安全显示，本次调用已拒绝。");
                });
                return Deny;
            }
            let (reply, receive) = oneshot::channel();
            if self
                .requests
                .try_send(Approval {
                    text,
                    card,
                    project_review,
                    allows_task: prompt["allowedDecisions"]
                        .as_array()
                        .is_some_and(|choices| choices.iter().any(|choice| choice == "allow_task")),
                    workspace_id: prompt["approval"]["workspaceId"]
                        .as_str()
                        .map(str::to_owned),
                    row: prompt["approval"].clone(),
                    operation: uuid::Uuid::new_v4().to_string(),
                    selected: 0,
                    reply,
                    scroll: 0,
                    shown_at: None,
                    turn_id: prompt["approval"]["turnId"].as_str().map(str::to_owned),
                })
                .is_err()
            {
                return Deny;
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Cancel,
                answer = receive => answer.unwrap_or(Deny),
            }
        })
    }
}

pub(in crate::terminal) fn compact_bounded_text(text: &str, limit: usize) -> String {
    let clean = peer_tui::terminal_text(text);
    let single_line = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.len() <= limit {
        return single_line;
    }
    let mut end = limit.min(single_line.len());
    while end > 0 && !single_line.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = single_line[..end].trim_end().to_owned();
    out.push('…');
    out
}

pub(in crate::terminal) fn bounded_text(text: &str, limit: usize) -> String {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut preview = peer_tui::terminal_text(&text[..end]);
    if end < text.len() {
        preview.push_str(" ［预览，完整正文见导出］");
    }
    preview
}

fn next_boundary(text: &str, mut start: usize) -> usize {
    while !text.is_char_boundary(start) {
        start += 1;
    }
    start
}
