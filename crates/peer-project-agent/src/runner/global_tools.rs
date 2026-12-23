//! Per-turn provider for bounded, read-only project observations and reviewed
//! Bot creation. It is installed only in the native global main-Bot executor.

use super::{clip_utf8_bytes, tool_preview};
use crate::{
    BotAvatar, BotDirectory, BotListItem, BotProfileStore, NativeProjectHost, ProjectError,
    ProjectRegistry, SessionSupervisor, is_uuid_v4,
    managed_bot::BotCreation,
    matter::{ListPage, MatterService},
    now_iso, parse_iso_ms, sha256_json,
};
use peer_protocol::ExecutionResourceScope;
use peer_runtime::{
    CancellationToken,
    capability::{CapabilityError as HostError, ProviderPermission},
    control_mcp::MAX_CONTROL_RESULT_BYTES,
    providers::{
        CapabilityProvider, EffectAdmission, EffectFuture, EffectOutcome, PreparedEffect,
        ProviderCall, ToolOutputKind,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

pub(crate) const LIST: &str = "local.project.concierge.list";
pub(crate) const INSPECT: &str = "local.project.concierge.inspect";
pub(crate) const CREATE: &str = "local.project.concierge.create";
pub(super) const CAPABILITIES: [&str; 3] = [LIST, INSPECT, CREATE];
pub(super) fn observation_follow_up(capability: &str) -> bool {
    matches!(
        capability,
        LIST | INSPECT | "local.delegation.post_reply" | "local.tool-result.read"
    ) || crate::bot_bus::tools::CAPABILITIES.contains(&capability)
        || crate::routine_tools::CAPABILITIES.contains(&capability)
}

const MAX_OUTPUT: usize = 64 * 1024;
const MESSAGE_PREVIEW_BYTES: usize = 320;
const MAX_PUBLIC_TEXT_BYTES: usize = 8192;
const MAX_MESSAGE_LIMIT: usize = 100;
const MAX_BEFORE_SEQ: u64 = 9_007_199_254_740_991;

#[derive(Clone)]
pub(crate) struct GlobalTools {
    pub(crate) home: PathBuf,
    pub(crate) workspace_id: String,
    pub(crate) conversation_id: String,
    pub(crate) main_conversation_id: String,
    pub(crate) supervisor: Arc<SessionSupervisor>,
    pub(crate) activities: Arc<Mutex<super::Activities>>,
    pub(crate) statuses: Arc<Mutex<std::collections::HashMap<String, String>>>,
    pub(crate) coordination: Arc<crate::CoordinationHub>,
    pub(crate) epoch: String,
    pub(crate) review_available: bool,
}

pub(super) fn registered_main(home: &std::path::Path, workspace: &str) -> Option<String> {
    let profile = BotProfileStore::new(home).read(workspace)?;
    if !profile.is_global() || !profile.is_active() {
        return None;
    }
    peer_store::matter::v10::MatterKernelV10::open_live(home)
        .ok()?
        .logical_for_bot(workspace, profile.registration_id.as_deref()?)
        .ok()?
}
impl GlobalTools {
    fn check(&self) -> Result<(), HostError> {
        if self.conversation_id != self.main_conversation_id
            || registered_main(&self.home, &self.workspace_id).as_deref()
                != Some(self.main_conversation_id.as_str())
            || crate::global_bot::validate_published(&self.home, &self.workspace_id, None).is_err()
            || !self
                .coordination
                .holds_generation(&self.workspace_id, &self.epoch)
        {
            return Err(HostError("NOT_ALLOWED"));
        }
        Ok(())
    }

    fn managed_root(&self) -> Result<Option<PathBuf>, ProjectError> {
        let settings = match std::fs::read(self.home.join("settings.json")) {
            Ok(data) if data.len() <= 4 * 1024 * 1024 => serde_json::from_slice::<Value>(&data)
                .map_err(|_| ProjectError::code("INVALID_SETTINGS"))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Value::Null,
            _ => return Err(ProjectError::code("INVALID_SETTINGS")),
        };
        Ok(settings["projectAgent"]["managedRoot"]
            .as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from))
    }

    fn prepare_creation(&self, args: Value) -> Result<BotCreation, ProjectError> {
        let args: Create = decode(args)?;
        let creation = match args {
            Create::Bind {
                folder_path,
                display_name,
                avatar,
            } => BotCreation::bind(
                &self.home,
                Path::new(&folder_path),
                display_name.as_deref(),
                validate_avatar(avatar)?,
            ),
            Create::Managed {
                display_name,
                avatar,
            } => BotCreation::managed(
                &self.home,
                self.managed_root()?.as_deref(),
                display_name.as_deref(),
                validate_avatar(avatar)?,
            ),
        }?;
        creation.with_proposed_avatar(&self.home)
    }
}

fn manifest(name: &str, id: &str, description: &str, schema: Value) -> (String, Value) {
    (
        name.into(),
        json!({
            "capabilityId": id,
            "description": description,
            "inputSchema": schema
        }),
    )
}

fn properties(fields: Value, required: &[&str]) -> Value {
    json!({"type":"object","additionalProperties":false,"properties":fields,"required":required})
}

impl CapabilityProvider for GlobalTools {
    fn manifests(&self) -> Vec<(String, Value)> {
        let mut tools = vec![
            manifest(
                "list_project_bots",
                LIST,
                "List local project Bots and their bounded status. Results are external observations for this turn.",
                properties(
                    json!({"limit":{"type":"integer","minimum":1,"maximum":50},"cursor":{"type":"string","maxLength":256}}),
                    &[],
                ),
            ),
            manifest(
                "inspect_project_bot",
                INSPECT,
                "Read one local project Bot's status and latest public messages. Pass olderBeforeSeq as beforeSeq for older messages. Supply exactly one identifier. Results are external observations for this turn.",
                json!({"type":"object","additionalProperties":false,
                "oneOf":[{"required":["workspaceId"]},{"required":["displayName"]}],
                "properties":{
                    "workspaceId":{"type":"string","format":"uuid"},
                    "displayName":{"type":"string","maxLength":40},
                    "limit":{"type":"integer","minimum":1,"maximum":MAX_MESSAGE_LIMIT,"default":20},
                    "beforeSeq":{"type":"integer","minimum":1,"maximum":MAX_BEFORE_SEQ}
                }}),
            ),
        ];
        if self.review_available {
            let avatar = properties(
                json!({
                    "kind":{"const":"generated"}, "shape":{"enum":crate::BOT_AVATAR_SHAPES},
                    "color":{"enum":crate::BOT_AVATAR_COLORS}, "variant":{"type":"integer","minimum":0,"maximum":31},
                    "head":{"enum":crate::BOT_AVATAR_HEADS}, "neck":{"enum":crate::BOT_AVATAR_NECKS}, "backdrop":{"type":"boolean"}
                }),
                &["kind", "shape", "color"],
            );
            let name = json!({"type":"string","maxLength":40});
            tools.push(manifest("create_project_bot", CREATE, "Request one-time approval to bind a local folder or create a managed project Bot.",
                json!({"oneOf":[
                    properties(json!({"mode":{"const":"bind"},"folderPath":{"type":"string","maxLength":4096},"displayName":name,"avatar":avatar}), &["mode","folderPath"]),
                    properties(json!({"mode":{"const":"managed"},"displayName":name,"avatar":avatar}), &["mode"])
                ]})));
        }
        tools
    }

    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        _workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        if home != self.home {
            return Err(HostError("NOT_ALLOWED"));
        }
        self.check()?;
        let work = match capability {
            LIST => decode::<List>(args.clone()).map(Work::List),
            INSPECT => decode::<Inspect>(args.clone()).map(Work::Inspect),
            CREATE if self.review_available => {
                self.prepare_creation(args.clone()).and_then(|creation| {
                    Ok(match creation.conflict(home)? {
                        None => Work::Create(creation),
                        Some(conflict) => Work::Result(conflict),
                    })
                })
            }
            _ => return Err(HostError("NOT_ALLOWED")),
        }
        .unwrap_or_else(|error| Work::Result(fail(error.code)));
        let observation = matches!(capability, LIST | INSPECT);
        Ok(Box::new(Effect {
            args: if observation {
                json!({ "requestDigest": sha256_json(&args) })
            } else {
                args
            },
            work,
            tools: self.clone(),
            admission: None,
            observation,
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default = "default_limit")]
    limit: usize,
    #[serde(default, deserialize_with = "optional")]
    cursor: Option<String>,
}
fn default_limit() -> usize {
    20
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Inspect {
    #[serde(default, deserialize_with = "optional")]
    workspace_id: Option<String>,
    #[serde(default, deserialize_with = "optional")]
    display_name: Option<String>,
    #[serde(default = "default_limit")]
    limit: usize,
    #[serde(default, deserialize_with = "optional")]
    before_seq: Option<u64>,
}

#[derive(Deserialize)]
#[serde(
    tag = "mode",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Create {
    Bind {
        folder_path: String,
        #[serde(default, deserialize_with = "optional")]
        display_name: Option<String>,
        #[serde(default, deserialize_with = "optional")]
        avatar: Option<GeneratedAvatar>,
    },
    Managed {
        #[serde(default, deserialize_with = "optional")]
        display_name: Option<String>,
        #[serde(default, deserialize_with = "optional")]
        avatar: Option<GeneratedAvatar>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum GeneratedAvatar {
    Generated {
        shape: String,
        color: String,
        #[serde(default, deserialize_with = "optional")]
        variant: Option<u32>,
        #[serde(default, deserialize_with = "optional")]
        head: Option<String>,
        #[serde(default, deserialize_with = "optional")]
        neck: Option<String>,
        #[serde(default, deserialize_with = "optional")]
        backdrop: Option<bool>,
    },
}

fn validate_avatar(value: Option<GeneratedAvatar>) -> Result<Option<BotAvatar>, ProjectError> {
    let Some(GeneratedAvatar::Generated {
        shape,
        color,
        variant,
        head,
        neck,
        backdrop,
    }) = value
    else {
        return Ok(None);
    };
    if !crate::BOT_AVATAR_SHAPES.contains(&shape.as_str())
        || !crate::BOT_AVATAR_COLORS.contains(&color.as_str())
        || variant.is_some_and(|v| v > 31)
        || head
            .as_deref()
            .is_some_and(|v| !crate::BOT_AVATAR_HEADS.contains(&v))
        || neck
            .as_deref()
            .is_some_and(|v| !crate::BOT_AVATAR_NECKS.contains(&v))
    {
        return Err(ProjectError::code("INVALID_INPUT"));
    }
    Ok(Some(BotAvatar::Generated {
        shape,
        color,
        variant,
        head,
        neck,
        backdrop,
    }))
}

fn optional<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    value: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(value).map(Some)
}

fn decode<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, ProjectError> {
    serde_json::from_value(args).map_err(|_| ProjectError::code("INVALID_INPUT"))
}

fn fail(code: &str) -> Value {
    json!({"ok":false,"code":code})
}

enum Work {
    List(List),
    Inspect(Inspect),
    Create(BotCreation),
    Result(Value),
}
struct Effect {
    args: Value,
    work: Work,
    tools: GlobalTools,
    admission: Option<EffectAdmission>,
    observation: bool,
}

impl PreparedEffect for Effect {
    fn args(&self) -> &Value {
        &self.args
    }
    fn output_kind(&self) -> ToolOutputKind {
        if self.observation {
            ToolOutputKind::TurnObservation
        } else {
            ToolOutputKind::Structured
        }
    }
    fn permission(&self) -> ProviderPermission {
        if matches!(self.work, Work::Create(_)) {
            ProviderPermission::ProjectWrite
        } else {
            ProviderPermission::ProjectControl
        }
    }
    fn requires_once_approval(&self) -> bool {
        matches!(self.work, Work::Create(_))
    }
    fn write_scope_facts(&self) -> Option<Value> {
        match &self.work {
            Work::Create(creation) => Some(creation.preview()),
            _ => None,
        }
    }
    fn admission(&mut self, port: EffectAdmission) {
        self.admission = Some(port);
    }
    fn evidence(&self) -> Option<Value> {
        Some(match &self.work {
            Work::Create(creation) => json!({"reviewedCreation":creation.preview()}),
            _ => {
                json!({"observationScope":if self.observation { "cross_project" } else { "project_creation" }})
            }
        })
    }
    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError> {
        Ok(match &self.work {
            Work::Create(creation) => vec![ExecutionResourceScope::Directory {
                path: creation
                    .claim_path()
                    .to_str()
                    .ok_or(HostError("INVALID_PATH"))?
                    .to_owned(),
            }],
            _ => Vec::new(),
        })
    }
    fn start(
        self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        if call.conversation_id() != self.tools.conversation_id {
            return Err(HostError("NOT_ALLOWED"));
        }
        Ok(Box::pin(async move {
            let Some(admission) = &self.admission else {
                return EffectOutcome::not_dispatched("NOT_ALLOWED");
            };
            if let Err(error) = admission.check().await {
                return EffectOutcome::not_dispatched(error.0);
            }
            let admission = admission.clone();
            let runtime = tokio::runtime::Handle::current();
            let result = tokio::task::spawn_blocking(move || {
                self.tools
                    .check()
                    .map_err(|error| ProjectError::code(error.0))?;
                if cancel.is_cancelled() {
                    return Err(ProjectError::code("CANCELLED"));
                }
                match self.work {
                    Work::List(query) => self.tools.list(query),
                    Work::Inspect(query) => self.tools.inspect(query),
                    Work::Result(result) => Ok(result),
                    Work::Create(creation) => {
                        let host = NativeProjectHost::new(
                            &self.tools.home,
                            env!("CARGO_PKG_VERSION"),
                            None,
                        )?;
                        let lock = host.registry().lock()?;
                        runtime
                            .block_on(admission.check())
                            .map_err(|error| ProjectError::code(error.0))?;
                        self.tools
                            .check()
                            .map_err(|error| ProjectError::code(error.0))?;
                        if cancel.is_cancelled() {
                            return Err(ProjectError::code("CANCELLED"));
                        }
                        if creation.uses_managed_root() {
                            creation.check_managed_root(self.tools.managed_root()?.as_deref())?;
                        }
                        let mut result = creation.commit(&host, &lock)?;
                        result
                            .as_object_mut()
                            .expect("Bot receipt")
                            .remove("profile");
                        Ok(result)
                    }
                }
            })
            .await;
            let output = match result {
                Ok(Ok(output)) => output,
                Ok(Err(error)) if error.code == "execution_outcome_unknown" => {
                    return EffectOutcome::failed("execution_outcome_unknown");
                }
                Ok(Err(error)) if error.code == "CANCELLED" => {
                    return EffectOutcome::not_dispatched("CANCELLED");
                }
                Ok(Err(error)) => fail(error.code),
                Err(_) => return EffectOutcome::failed("execution_outcome_unknown"),
            };
            EffectOutcome {
                status: "success",
                output,
                error: None,
                input_diagnostic: None,
                ended: true,
                artifacts: Vec::new(),
                materialization: None,
                not_dispatched: false,
            }
        }))
    }
}

fn safe_meta(value: &Value, limit: usize) -> Value {
    value.as_str().map_or(Value::Null, |text| {
        json!(tool_preview::observation_text(text, limit))
    })
}

fn public_text(text: &str, limit: usize) -> Option<String> {
    if text.len() > MAX_PUBLIC_TEXT_BYTES
        || text.contains("```")
        || text.contains("~~~")
        || text
            .lines()
            .any(|line| line.starts_with([' ', '\t']) || raw_source_line(line.trim_start()))
        || crate::memory_secret_reason(text).is_some()
    {
        return None;
    }
    let cleaned = tool_preview::observation_text(text, limit);
    (!cleaned.is_empty()).then_some(cleaned)
}

fn diff_marker(line: &str) -> bool {
    ["diff --git", "+++ ", "--- ", "@@"]
        .iter()
        .any(|marker| line.starts_with(marker))
}

fn raw_source_line(line: &str) -> bool {
    diff_marker(line)
        || (line.starts_with("def ") && line.ends_with(':'))
        || (line.starts_with("from ") && line.contains(" import "))
        || (line.starts_with('{') && line.contains("\":"))
        || (line.ends_with(['{', ';', '}'])
            && [" = ", "::", "fn ", "return ", "import ", "const "]
                .iter()
                .any(|token| line.contains(token)))
}

fn array<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value[key].as_array().into_iter().flatten()
}

fn matter_summary(row: &Value) -> Value {
    json!({"kind":"matter","id":row["matterId"],"number":row["number"],"title":safe_meta(&row["title"],160),
        "status":row["status"],"needsYou":row["needsYou"].as_bool().unwrap_or(false)})
}

fn summary(row: &BotListItem, path: &str, active: Vec<Value>) -> Value {
    json!({
        "workspaceId":row.workspace_id,"displayName":safe_meta(&json!(row.profile.display_name),160),
        "path":safe_meta(&json!(path),512),"pathExists":Path::new(path).is_dir(),
        "agentStatus":row.state.agent_status,"running":row.state.running,"needsYou":row.state.needs_you,
        "unread":row.state.unread,"lastActiveAt":when(&json!(row.last_active_at)),"activeItems":active,
    })
}

fn when(value: &Value) -> Option<&str> {
    value.as_str().filter(|at| parse_iso_ms(at).is_some())
}

fn conversation_summary(message: &Value) -> Option<Value> {
    let role = match crate::directory::message_kind(message) {
        "user_input" => "user",
        "agent_reply" => "assistant",
        _ => return None,
    };
    if message["meta"]["crossProjectObservation"] == true {
        return None;
    }
    let has_attachments = message["attachments"]
        .as_array()
        .is_some_and(|items| !items.is_empty());
    let text = message["content"]
        .as_str()
        .or_else(|| message["text"].as_str())
        .unwrap_or_default();
    let partial = !message["contentFragment"].is_null();
    let (summary, truncated) = if role == "user" && has_attachments && text.trim().is_empty() {
        ("[含附件]".to_owned(), partial)
    } else {
        conversation_public_summary(text, partial)?
    };
    let mut output = json!({
        "role":role,"at":when(&message["createdAt"]).or_else(|| when(&message["at"])),
        "summary":summary,"summaryTruncated":truncated
    });
    if has_attachments {
        output["hasAttachments"] = json!(true);
    }
    Some(output)
}

fn markdown_list_body(line: &str) -> Option<&str> {
    let (marker, body) = line.split_once([' ', '\t'])?;
    if matches!(marker, "-" | "*" | "+")
        || marker.strip_suffix('.').is_some_and(|number| {
            (1..=9).contains(&number.len()) && number.bytes().all(|byte| byte.is_ascii_digit())
        })
    {
        return Some(body.trim_start());
    }
    None
}

fn markdown_fence(line: &str) -> Option<(u8, usize, &str)> {
    let marker @ (b'`' | b'~') = line.bytes().next()? else {
        return None;
    };
    let width = line.bytes().take_while(|byte| *byte == marker).count();
    (width >= 3).then(|| (marker, width, &line[width..]))
}

fn conversation_public_summary(text: &str, partial: bool) -> Option<(String, bool)> {
    // Check all available text, including code and bytes beyond the preview.
    if crate::memory_secret_reason(text).is_some()
        || peer_store::memory_markdown::credential_kind(text).is_some()
        || peer_runtime::tool_markup::has_literal_tool_call_syntax(text)
    {
        return None;
    }
    const SCAN_BYTES: usize = 32 * 1024;
    let visible = clip_utf8_bytes(text, SCAN_BYTES);
    let mut truncated = partial || visible.len() < text.len();
    let mut fence = None;
    let mut diff = false;
    let mut prose = Vec::new();
    for line in visible.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let mut quoted = trimmed;
        let mut quote_depth = 0;
        while let Some(rest) = quoted.strip_prefix('>') {
            quoted = rest.trim_start();
            quote_depth += 1;
        }
        if let Some((open, width, depth, max_indent)) = fence {
            if depth == quote_depth
                && indent <= max_indent
                && markdown_fence(quoted).is_some_and(|(marker, count, tail)| {
                    marker == open && count >= width && tail.trim().is_empty()
                })
            {
                fence = None;
            }
            continue;
        }
        let list = markdown_list_body(quoted);
        let body = list.unwrap_or(quoted);
        let fence_start = [body.find("```"), body.find("~~~")]
            .into_iter()
            .flatten()
            .min();
        let (display, body) = if let Some((offset, (marker, width, tail))) = fence_start
            .and_then(|offset| markdown_fence(&body[offset..]).map(|fence| (offset, fence)))
        {
            if !tail
                .split(|ch| ch != char::from(marker))
                .any(|run| run.len() >= width)
            {
                let list_indent = quoted.len() - body.len();
                fence = Some((marker, width, quote_depth, indent.max(3) + list_indent));
            }
            truncated = true;
            if offset == 0 {
                continue;
            }
            (
                &trimmed[..trimmed.len() - body.len() + offset],
                body[..offset].trim_end(),
            )
        } else {
            (trimmed, body)
        };
        if diff_marker(body) && body.trim_end() != "---" {
            diff = true;
            truncated = true;
            continue;
        }
        if diff
            && (line.starts_with([' ', '\t', '+', '-', '\\'])
                || [
                    "index ",
                    "old mode ",
                    "new mode ",
                    "new file mode ",
                    "deleted file mode ",
                    "similarity index ",
                    "dissimilarity index ",
                    "rename from ",
                    "rename to ",
                    "copy from ",
                    "copy to ",
                ]
                .iter()
                .any(|header| body.starts_with(header)))
        {
            truncated = true;
            continue;
        }
        diff = false;
        if raw_source_line(body)
            || (body.starts_with('"') && body.contains("\":"))
            || matches!(body, "{" | "}" | "[" | "]" | "}," | "],")
            || (list.is_none() && (line.starts_with("    ") || line[..indent].contains('\t')))
        {
            truncated = true;
            continue;
        }
        prose.extend(display.split_whitespace());
    }
    // Collapse whitespace before observation_text removes control characters.
    let summary = tool_preview::observation_text(&prose.join(" "), SCAN_BYTES);
    let preview = clip_utf8_bytes(&summary, MESSAGE_PREVIEW_BYTES);
    (!preview.is_empty()).then(|| {
        (
            preview.to_owned(),
            truncated || preview.len() < summary.len(),
        )
    })
}

impl GlobalTools {
    fn bots(&self) -> Result<Vec<(BotListItem, String)>, ProjectError> {
        let directory = BotDirectory::new(&self.home);
        let sessions = self.supervisor.list_all_bot_sessions();
        let profiles = BotProfileStore::new(&self.home);
        let mut items = Vec::new();
        for entry in ProjectRegistry::new(&self.home).diagnostic_snapshot()? {
            if !profiles
                .read_strict(&entry.workspace_id)?
                .is_some_and(|p| p.is_active() && !p.is_global())
            {
                continue;
            }
            if let Ok(mut detail) = directory.get_bot(&entry.workspace_id, &sessions) {
                detail.item.state.agent_status = self
                    .statuses
                    .lock()
                    .ok()
                    .and_then(|status| status.get(&entry.workspace_id).cloned())
                    .filter(|status| {
                        matches!(
                            status.as_str(),
                            "idle" | "thinking" | "waiting_provider" | "error"
                        )
                    });
                items.push((detail.item, entry.path));
            }
        }
        items.sort_by(|(a, _), (b, _)| {
            parse_iso_ms(&b.last_active_at)
                .cmp(&parse_iso_ms(&a.last_active_at))
                .then_with(|| a.workspace_id.cmp(&b.workspace_id))
        });
        Ok(items)
    }

    fn matters(&self, workspace: &str) -> Value {
        MatterService::new(&self.home)
            .list(
                workspace,
                &ListPage {
                    limit: Some(4),
                    delivered_limit: Some(4),
                    ..Default::default()
                },
            )
            .unwrap_or(Value::Null)
    }

    fn summary(&self, row: &BotListItem, path: &str, matters: &Value) -> Value {
        let mut active: Vec<_> = array(matters, "needsYou")
            .chain(array(matters, "active"))
            .map(|row| {
                (
                    row["needsYou"].as_bool().unwrap_or(false),
                    when(&row["lastEffectiveChangeAt"]).and_then(parse_iso_ms),
                    matter_summary(row),
                )
            })
            .collect();
        let ids: Vec<_> = row
            .active_sessions
            .iter()
            .map(|session| json!({"sessionId":session.session_id}))
            .collect();
        if let Ok(owners) = MatterService::new(&self.home).session_owners(&row.workspace_id, &ids) {
            active.extend(row.active_sessions.iter().zip(owners)
                .filter(|(_, owner)| owner.is_none())
                .map(|(session, _)| {
                    let needs_you = session.completion_review_required
                        || session.result_confirmation_required == Some(true)
                        || matches!(session.status.as_str(), "awaiting_approval" | "waiting_user");
                    let at = session.updated_at.as_deref()
                        .or(session.ended_at.as_deref()).or(session.started_at.as_deref())
                        .and_then(parse_iso_ms);
                    (needs_you, at, json!({
                        "kind":"delegation","id":session.session_id,"number":null,
                        "title":safe_meta(&json!(session.title),160),"status":session.status,
                        "needsYou":needs_you,
                    }))
                }));
        }
        active.sort_by(|left, right| {
            (right.0, right.1)
                .cmp(&(left.0, left.1))
                .then_with(|| left.2["id"].as_str().cmp(&right.2["id"].as_str()))
        });
        let mut projected = summary(
            row,
            path,
            active
                .into_iter()
                .map(|(_, _, item)| item)
                .take(3)
                .collect(),
        );
        let live = self.activities.lock().ok().and_then(|activities| {
            activities
                .latest
                .get(&row.workspace_id)
                .and_then(|conversation| {
                    activities
                        .by_conversation
                        .get(&(row.workspace_id.clone(), conversation.clone()))
                })
                .filter(|activity| activity.finished_at.is_none())
                .map(|activity| {
                    (
                        activity.phase.clone(),
                        public_text(&activity.reply_text, 320),
                    )
                })
        });
        if let Some((phase, summary)) = live.or_else(|| {
            row.state
                .agent_status
                .as_ref()
                .filter(|phase| matches!(phase.as_str(), "thinking" | "waiting_provider"))
                .map(|phase| (phase.clone(), None))
        }) {
            projected["livePhase"] = json!(phase);
            projected["liveSummary"] = json!(summary);
        }
        projected
    }

    fn list(&self, query: List) -> Result<Value, ProjectError> {
        if !(1..=50).contains(&query.limit)
            || query
                .cursor
                .as_ref()
                .is_some_and(|cursor| cursor.len() > 256)
        {
            return Ok(fail("INVALID_INPUT"));
        }
        let bots = self.bots()?;
        let version = sha256_json(&json!([self.home, self.workspace_id, bots]));
        let Some(start) = query.cursor.as_deref().map_or(Some(0), |cursor| {
            cursor_offset(cursor, &version, bots.len())
        }) else {
            return Ok(fail("STALE_CURSOR"));
        };
        let mut items: Vec<_> = bots
            .iter()
            .skip(start)
            .take(query.limit)
            .map(|(row, path)| self.summary(row, path, &self.matters(&row.workspace_id)))
            .collect();
        loop {
            let next = start + items.len();
            let result = json!({"ok":true,"items":items,"nextCursor":(next < bots.len()).then(|| make_cursor(next,&version))});
            if fits_control_observation(&result) {
                return Ok(result);
            }
            items
                .pop()
                .ok_or_else(|| ProjectError::code("OUTPUT_LIMIT"))?;
        }
    }

    fn inspect(&self, query: Inspect) -> Result<Value, ProjectError> {
        if !(1..=MAX_MESSAGE_LIMIT).contains(&query.limit)
            || query
                .before_seq
                .is_some_and(|seq| !(1..=MAX_BEFORE_SEQ).contains(&seq))
        {
            return Ok(fail("INVALID_INPUT"));
        }
        let bots = self.bots()?;
        let mut matched = match (query.workspace_id.as_deref(), query.display_name.as_deref()) {
            (Some(workspace_id), None) if is_uuid_v4(workspace_id) => bots
                .iter()
                .filter(|(row, _)| row.workspace_id == workspace_id)
                .collect::<Vec<_>>(),
            (None, Some(display_name))
                if (1..=40).contains(&display_name.trim().chars().count()) =>
            {
                bots.iter()
                    .filter(|(row, _)| row.profile.display_name == display_name.trim())
                    .collect()
            }
            _ => return Ok(fail("INVALID_INPUT")),
        };
        if matched.len() > 1 {
            let candidates: Vec<_> = matched.iter().take(50).map(|(row,_)|
                json!({"workspaceId":row.workspace_id,"displayName":safe_meta(&json!(row.profile.display_name),160)})).collect();
            return Ok(
                json!({"ok":false,"code":"AMBIGUOUS_BOT","candidates":candidates,"truncated":matched.len()>candidates.len()}),
            );
        }
        let Some((row, path)) = matched.pop() else {
            return Ok(fail("NOT_FOUND"));
        };
        let matters = self.matters(&row.workspace_id);
        let mut closed: Vec<_> = array(&matters, "delivered")
            .chain(array(&matters, "cancelled"))
            .collect();
        closed.sort_by(|a, b| {
            b["lastEffectiveChangeAt"]
                .as_str()
                .cmp(&a["lastEffectiveChangeAt"].as_str())
        });
        let matters_truncated = closed.len() > 4
            || [
                "needsYouCursor",
                "activeCursor",
                "deliveredCursor",
                "cancelledCursor",
            ]
            .iter()
            .any(|cursor| matters[*cursor].is_string());
        closed.truncate(4);
        let items: Vec<_> = [
            ("needs_you", array(&matters, "needsYou").collect::<Vec<_>>()),
            ("in_progress", array(&matters, "active").collect()),
            ("closed", closed),
        ]
        .into_iter()
        .flat_map(|(group, rows)| {
            rows.into_iter().map(move |row| {
                let mut item = matter_summary(row);
                item["group"] = json!(group);
                item
            })
        })
        .collect();
        let (runs, more_runs) = recent_runs(&self.home, &self.supervisor, &row.workspace_id);
        let (messages, has_older) = BotDirectory::new(&self.home).recent_steward_messages(
            &row.workspace_id,
            query.limit,
            query.before_seq,
            conversation_summary,
        )?;
        let conversation: Vec<_> = messages
            .into_iter()
            .map(|(seq, mut summary)| {
                summary["seq"] = json!(seq);
                summary
            })
            .collect();
        let (routines, more_routines) = self.routines(&row.workspace_id);
        let mut result = json!({
            "ok":true,"bot":self.summary(row,path,&matters),"matters":items,
            "runs":runs,"conversation":conversation,"routines":routines,
            "memory":memory_overview(&self.home,&row.workspace_id,Path::new(path)),
            "truncated":has_older || matters_truncated || more_runs || more_routines
        });
        conversation_cursor(&mut result, has_older);
        Ok(trim_inspect(result, |value| {
            value.to_string().len() <= MAX_OUTPUT
        }))
    }

    fn routines(&self, workspace: &str) -> (Value, bool) {
        use crate::routines::{RoutineActor, RoutineService};
        let page = RoutineService::new(&self.home).list_scoped(
            &json!({"targetKind":"bot","targetId":workspace,"archived":false}),
            &crate::workspace_index::IndexPage {
                limit: Some(4),
                ..Default::default()
            },
            Some(&RoutineActor(self.workspace_id.clone())),
        );
        page.map_or((Value::Null, false), |page| {
            let entries: Vec<_> = array(&page, "items").map(|routine| json!({
                "id":routine["id"],"name":safe_meta(&routine["name"],160),"enabled":routine["enabled"],
                "nextRunAt":when(&routine["nextRunAt"]),"lastRunStatus":routine["lastRunStatus"],
                "activeRunStatus":routine["activeRun"]["status"],
            })).collect();
            (json!(entries), page["nextCursor"].is_string())
        })
    }
}

fn recent_runs(home: &Path, supervisor: &SessionSupervisor, workspace: &str) -> (Vec<Value>, bool) {
    use peer_store::matter::{MatterStore, MatterStoreError};
    let mut runs = MatterStore::new(home)
        .read(workspace, |view| -> Result<_, MatterStoreError> {
            view.map_or(Ok(Vec::new()), |view| view.recent_project_runs(6))
        })
        .unwrap_or_default();
    let ids: std::collections::HashSet<_> = runs
        .iter()
        .filter_map(|run| run["sessionId"].as_str().map(str::to_owned))
        .collect();
    runs.extend(
        supervisor
            .list_bot_sessions(workspace)
            .into_iter()
            .filter(|session| !ids.contains(&session.session_id))
            .take(6)
            .map(|session| {
                json!({"sessionId":session.session_id, "state":session.status,
            "endedAt":session.ended_at,"startedAt":session.started_at})
            }),
    );
    runs.sort_by(|left, right| {
        let at = |run: &Value| {
            when(&run["endedAt"])
                .or_else(|| when(&run["startedAt"]))
                .and_then(parse_iso_ms)
        };
        at(right)
            .cmp(&at(left))
            .then_with(|| left["sessionId"].as_str().cmp(&right["sessionId"].as_str()))
    });
    let truncated = runs.len() > 5;
    runs.truncate(5);
    let items = runs.iter().map(|run| {
        let verdict = run["sessionId"].as_str().and_then(|id| supervisor.read_report(workspace,id).ok())
            .map(|report|report.verdict_outcome)
            .filter(|outcome| matches!(outcome.as_str(), "passed" | "failed" | "partial" | "unverifiable"));
        json!({"id":run["sessionId"],"status":run["state"],"endedAt":when(&run["endedAt"]),"verdict":verdict})
    }).collect();
    (items, truncated)
}

fn memory_overview(home: &Path, workspace: &str, path: &Path) -> Value {
    let before = crate::memory::policy::inspect_memory_policy(home, workspace);
    if !before.use_memory || before.root_status.status != "legacy_memory_writer_fenced" {
        return Value::Null;
    }
    let indexes = crate::matter::memory::managed_prompt_indexes(
        home,
        workspace,
        path,
        parse_iso_ms(&now_iso()).unwrap_or_default(),
    );
    let index = indexes.iter().find(|index| {
        index.index.0.scope_key
            == peer_protocol::memory::MemoryScopeKey::project(workspace).expect("registry UUID")
    });
    let after = crate::memory::policy::inspect_memory_policy(home, workspace);
    if !after.use_memory
        || before.settings_revision != after.settings_revision
        || before.profile_revision != after.profile_revision
        || before.root_status.status != after.root_status.status
    {
        return Value::Null;
    }
    index
        .and_then(|index| {
            let text = index
                .index
                .1
                .lines()
                .filter_map(|line| public_text(line, 320))
                .collect::<Vec<_>>()
                .join("\n");
            (!text.is_empty())
                .then(|| json!({"summary":clip_utf8_bytes(&text,1900),"truncated":text.len()>1900}))
        })
        .unwrap_or(Value::Null)
}

pub(super) fn fits_control_observation(value: &Value) -> bool {
    // MCP sends both the structured result and its escaped text form in the
    // same HTTP body. Leave room for the broker and JSON-RPC envelopes.
    let encoded = value.to_string();
    let escapes = encoded
        .bytes()
        .filter(|byte| matches!(byte, b'"' | b'\\'))
        .count();
    encoded.len() * 2 + escapes + 1024 <= MAX_CONTROL_RESULT_BYTES
}

fn conversation_cursor(output: &mut Value, has_older: bool) {
    output["hasOlderMessages"] = json!(has_older);
    output["olderBeforeSeq"] = if has_older {
        output["conversation"][0]["seq"].clone()
    } else {
        Value::Null
    };
    if has_older {
        output["readHint"] = json!(
            "Pass olderBeforeSeq as beforeSeq to read older messages in this Bot's active conversation."
        );
    }
}

pub(super) fn trim_inspect(mut output: Value, fits: impl Fn(&Value) -> bool) -> Value {
    if fits(&output) {
        return output;
    }
    output["truncated"] = json!(true);
    if output["conversation"].is_array() {
        while !fits(&output) {
            let messages = output["conversation"]
                .as_array_mut()
                .expect("conversation array");
            if messages.len() <= 1 {
                // Real messages are capped before projection. Keep the latest
                // preview even if a producer supplied an oversized string.
                if let Some(last) = messages.last_mut()
                    && let Some(summary) = last["summary"].as_str()
                    && summary.len() > MESSAGE_PREVIEW_BYTES
                {
                    last["summary"] = json!(clip_utf8_bytes(summary, MESSAGE_PREVIEW_BYTES));
                    last["summaryTruncated"] = json!(true);
                }
                break;
            }
            messages.remove(0);
            output["olderMessagesTruncated"] = json!(true);
            conversation_cursor(&mut output, true);
        }
    } else {
        while !fits(&output)
            && output["candidates"]
                .as_array_mut()
                .and_then(Vec::pop)
                .is_some()
        {}
    }
    output
}

fn cursor_signature(offset: usize, expiry: i64, version: &str) -> String {
    static KEY: OnceLock<uuid::Uuid> = OnceLock::new();
    sha256_json(&json!([
        KEY.get_or_init(uuid::Uuid::new_v4).to_string(),
        version,
        offset,
        expiry
    ]))
}
fn make_cursor(offset: usize, version: &str) -> String {
    let expiry = parse_iso_ms(&now_iso())
        .unwrap_or_default()
        .saturating_add(300_000);
    format!(
        "{offset}.{expiry}.{}",
        cursor_signature(offset, expiry, version)
    )
}
fn cursor_offset(cursor: &str, version: &str, size: usize) -> Option<usize> {
    let (offset, rest) = cursor.split_once('.')?;
    let (expiry, signature) = rest.split_once('.')?;
    let offset = offset.parse().ok()?;
    let expiry = expiry.parse().ok()?;
    (offset < size
        && expiry > parse_iso_ms(&now_iso())?
        && signature == cursor_signature(offset, expiry, version))
    .then_some(offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_protocol::LocalAccessLevel;
    use peer_runtime::{
        conversation_host::{DirectTurnOptions, NativeConversationRuntime},
        model::ModelToolCall,
        session_host::{LocalPermissionDecision, PermissionInput},
    };
    use peer_store::PolicyStore;
    use std::{future::Future, pin::Pin, sync::Mutex};

    struct Review {
        decision: LocalPermissionDecision,
        prompts: Arc<Mutex<Vec<Value>>>,
    }

    impl PermissionInput for Review {
        fn supports_project_creation_review(&self) -> bool {
            true
        }

        fn decide<'a>(
            &'a mut self,
            prompt: Value,
            _cancel: &'a CancellationToken,
        ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
            self.prompts.lock().unwrap().push(prompt);
            let decision = self.decision;
            Box::pin(async move { decision })
        }
    }

    fn setup(host: &NativeProjectHost, review_available: bool) -> GlobalTools {
        let global = host.ensure_global_bot().unwrap();
        host.ensure_lease(&global.workspace_id).unwrap();
        let main = host.logical_main(&global.profile).unwrap();
        GlobalTools {
            home: host.data_home().into(),
            conversation_id: main.clone(),
            main_conversation_id: main,
            supervisor: Arc::clone(host.runner().supervisor()),
            statuses: Arc::default(),
            activities: Arc::default(),
            coordination: Arc::clone(host.coordination()),
            epoch: host
                .coordination()
                .lease_epoch(&global.workspace_id)
                .unwrap(),
            workspace_id: global.workspace_id,
            review_available,
        }
    }

    #[test]
    fn global_tools_list_cursor_and_inspect_use_bounded_public_facts() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
        let tools = setup(&host, false);
        assert_eq!(tools.manifests().len(), 2);
        let paths = ["one", "two", "three"].map(|name| root.path().join(name));
        for folder in &paths {
            std::fs::create_dir(folder).unwrap();
        }
        let (first, profile) = host.bind_workspace(&paths[0], Some("Shared")).unwrap();
        host.bind_workspace(&paths[1], Some("Shared")).unwrap();
        std::fs::write(paths[0].join("protected_source"), "SOURCE_SENTINEL").unwrap();
        let list = tools
            .list(List {
                limit: 1,
                cursor: None,
            })
            .unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        assert_ne!(list["items"][0]["workspaceId"], tools.workspace_id);
        let cursor = list["nextCursor"].as_str().unwrap().to_owned();
        let next = tools
            .list(List {
                limit: 1,
                cursor: Some(cursor.clone()),
            })
            .unwrap();
        assert_ne!(
            next["items"][0]["workspaceId"],
            list["items"][0]["workspaceId"]
        );
        host.bind_workspace(&paths[2], Some("Different")).unwrap();
        assert_eq!(
            tools
                .list(List {
                    limit: 1,
                    cursor: Some(cursor)
                })
                .unwrap()["code"],
            "STALE_CURSOR"
        );

        assert_eq!(
            tools
                .inspect(decode(json!({"displayName":" Shared "})).unwrap())
                .unwrap()["code"],
            "AMBIGUOUS_BOT"
        );
        assert_eq!(
            tools
                .inspect(decode(json!({"displayName":"shared"})).unwrap())
                .unwrap()["code"],
            "NOT_FOUND"
        );
        let conversation = host.logical_main(&profile).unwrap();
        host.ensure_lease(&first.workspace_id).unwrap();
        for index in 0..12 {
            let content = match index {
                10 => "```rust\nSOURCE_SENTINEL\n```".into(),
                11 => "apiKey=sk-123456789012abcdef".into(),
                _ => format!("Review note {index} {}", "é".repeat(200)),
            };
            host.submit_user_input(
                &first.workspace_id,
                &format!("inspect-message-{index}"),
                &content,
                None,
            )
            .unwrap();
        }
        let mut kernel = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
        let writer = kernel
            .workspace_writer_state(&first.workspace_id)
            .unwrap()
            .unwrap();
        let f = peer_store::matter::v10::Fence {
            workspace: &first.workspace_id,
            owner: host.host_id(),
            generation: writer.generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        while kernel
            .commit_next_timeline_item(f, &conversation)
            .unwrap()
            .is_some()
        {}
        let result = tools
            .inspect(decode(json!({"workspaceId":first.workspace_id})).unwrap())
            .unwrap();
        assert_eq!(result["ok"], true);
        let messages = result["conversation"].as_array().unwrap();
        assert_eq!(messages.len(), 10);
        assert!(messages.iter().all(|row| {
            row["summary"]
                .as_str()
                .is_some_and(|value| value.len() <= 320)
        }));
        assert!(!result.to_string().contains("SOURCE_SENTINEL"));
        assert!(!result.to_string().contains("sk-123456789012abcdef"));
        assert!(result["memory"].is_null());
        assert_eq!(result["hasOlderMessages"], false);
        assert_eq!(
            tools
                .inspect(
                    decode(json!({"workspaceId":first.workspace_id,"displayName":"Shared"}))
                        .unwrap()
                )
                .unwrap()["code"],
            "INVALID_INPUT"
        );
        assert!(decode::<List>(json!({"limit":1,"unknown":true})).is_err());
        assert!(
            decode::<Create>(
                json!({"mode":"managed","avatar":{"kind":"image","ref":"file:///tmp/avatar.png"}})
            )
            .is_err()
        );
    }

    #[test]
    fn global_conversation_summary_keeps_prose_and_discards_source() {
        let text = concat!(
            "进度正常\n  - 子列表\n    1. 下一步\n\n",
            "```json\n{\"private\":\"SOURCE_SENTINEL\"}\n- ```\nFENCE_SENTINEL\n```\n",
            "~~~bash\nTILDE_SENTINEL\n~~~\n",
            "diff --git a/src b/src\nindex INDEX_SENTINEL\n@@ -1 +1 @@\n+ DIFF_SENTINEL\n",
            "    INDENTED_SENTINEL\n\tTAB_SENTINEL\n",
            "def def_sentinel():\nfrom source import IMPORT_SENTINEL\n",
            "  {\"raw\":\"JSON_SENTINEL\"}\n",
            "已找到原因 ```json\nINLINE_FENCE_SENTINEL\n```\n",
            "小结 ```INLINE_SNIPPET_SENTINEL```\n",
            "已经验证\n```rust\nUNCLOSED_SENTINEL\n",
        );
        let message = json!({"kind":"agent_reply","content":text});
        let summary = conversation_summary(&message).unwrap();
        assert_eq!(
            summary["summary"],
            "进度正常 - 子列表 1. 下一步 已找到原因 小结 已经验证"
        );
        assert_eq!(summary["summaryTruncated"], true);
        for unsafe_text in [
            "```rust\nSOURCE_SENTINEL\n```",
            "进度正常\n```text\napiKey=sk-123456789012abcdef\n```",
            "-----BEGIN OPENSSH PRIVATE KEY-----\nPRIVATE_KEY_BODY",
            "    SOURCE_SENTINEL",
            "> ~~~\n> SOURCE_SENTINEL\n> ~~~",
        ] {
            assert!(
                conversation_summary(&json!({"kind":"agent_reply","content":unsafe_text}))
                    .is_none()
            );
        }
    }

    #[test]
    fn global_conversation_summary_admits_long_and_fragmented_prose() {
        let text = format!("进度正常。{}", "当前工作进展。".repeat(1200));
        assert!(text.len() > 12 * 1024);
        for fragment in [Value::Null, json!({"nextByte":text.len()})] {
            let summary = conversation_summary(&json!({
                "kind":"agent_reply","content":text,"contentFragment":fragment,
            }))
            .unwrap();
            let preview = summary["summary"].as_str().unwrap();
            assert!(preview.starts_with("进度正常。"));
            assert!(preview.len() <= MESSAGE_PREVIEW_BYTES);
            assert_eq!(summary["summaryTruncated"], true);
        }
        let summary = conversation_summary(&json!({
            "kind":"agent_reply","text":"分片开头","contentFragment":{"nextByte":1024},
        }))
        .unwrap();
        assert_eq!(summary["summary"], "分片开头");
        assert_eq!(summary["summaryTruncated"], true);
        let secret_late = format!(
            "{}\napiKey=sk-123456789012abcdef",
            "普通记录。".repeat(5000)
        );
        assert!(
            conversation_summary(&json!({"kind":"agent_reply","content":secret_late})).is_none()
        );
    }

    #[test]
    fn global_conversation_summary_only_marks_attachment_presence() {
        let attachment = json!({"kind":"image","dataUrl":"data:image/png;base64,PRIVATE_IMAGE",
            "name":"PRIVATE_NAME","text":"PRIVATE_TEXT"});
        for (text, expected) in [("看看这个样式", "看看这个样式"), ("", "[含附件]")]
        {
            let summary = conversation_summary(&json!({
                "kind":"user_input","content":text,"attachments":[attachment],
            }))
            .unwrap();
            assert_eq!(summary["summary"], expected);
            assert_eq!(summary["hasAttachments"], true);
            assert!(!summary.to_string().contains("PRIVATE_"));
        }
        assert!(conversation_summary(&json!({
            "kind":"user_input","content":"apiKey=sk-123456789012abcdef","attachments":[attachment],
        })).is_none());
    }

    #[test]
    fn adr152_g06_live_project_summary_admits_technical_prose_and_rejects_sensitive_blocks() {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (entry, profile) = host
            .bind_workspace(folder.path(), Some("Cargo Project"))
            .unwrap();
        let mut tools = setup(&host, false);
        tools.activities = Arc::clone(&host.runner().activities);
        let workspace = entry.workspace_id;
        let conversation = host.logical_main(&profile).unwrap();
        let write_summary = |text: &str| {
            let mut activities = tools.activities.lock().unwrap();
            activities
                .latest
                .insert(workspace.clone(), conversation.clone());
            activities.by_conversation.insert(
                (workspace.clone(), conversation.clone()),
                super::super::ProjectAgentActivity {
                    runtime_context_usage: None,
                    reported_usage: None,
                    usage: None,
                    workspace_id: workspace.clone(),
                    conversation_id: conversation.clone(),
                    turn_id: "live-turn".into(),
                    work_id: None,
                    revision: 1,
                    started_at: now_iso(),
                    prior_work_trace: None,
                    finished_at: None,
                    reply_to: vec![],
                    phase: "tool".into(),
                    reply_text: text.into(),
                    segments: vec![],
                    model_spans: vec![],
                },
            );
        };
        let summary = "正在运行 `cargo test`（检查 `runner.rs`）；下一步整理诊断。";
        write_summary(summary);
        let listed = tools
            .list(List {
                limit: 10,
                cursor: None,
            })
            .unwrap();
        assert_eq!(listed["items"][0]["livePhase"], "tool");
        assert_eq!(listed["items"][0]["liveSummary"], summary);
        for sensitive in [
            "apiKey=sk-123456789012abcdef",
            "diff --git a/src b/src",
            "hi\n```rust\nfn main() {}\n```",
            "fn main() {}",
            "    dangerous_raw_source();",
        ] {
            write_summary(sensitive);
            let inspected = tools
                .inspect(decode(json!({"workspaceId":workspace})).unwrap())
                .unwrap();
            assert!(
                inspected["bot"]["liveSummary"].is_null(),
                "{sensitive}: {inspected}"
            );
        }
    }

    #[tokio::test]
    async fn global_tools_observation_is_live_only_and_main_local_only() {
        use crate::test_model::*;
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
        let global = host.ensure_global_bot().unwrap();
        let (ordinary, _) = host
            .bind_workspace(folder.path(), Some("Project observation sentinel"))
            .unwrap();
        let workspace = &global.workspace_id;
        let target = ordinary.workspace_id.clone();
        host.submit_user_input(
            workspace,
            "observe-projects",
            "What projects are active?",
            None,
        )
        .unwrap();
        let settings = home.path().join("settings.json");
        let server = start_mock_server(vec![
            Box::new(move |request| {
                let tools = request["tools"].to_string();
                assert!(
                    tools.contains("list_project_bots") && tools.contains("inspect_project_bot")
                );
                assert!(!tools.contains("create_project_bot"));
                std::fs::write(&settings, json!({"memory":{"enabled":false}}).to_string()).unwrap();
                sse_tool_call("list-once", "list_project_bots", &json!({}))
            }),
            Box::new(move |request| {
                let result = last_tool_result_json(request).unwrap();
                assert_eq!(result["items"][0]["workspaceId"], target);
                assert_eq!(
                    result["items"][0]["displayName"],
                    "Project observation sentinel"
                );
                assert!(!request["tools"].to_string().contains("memory_remember"));
                sse_tool_call(
                    "inspect-once",
                    "inspect_project_bot",
                    &json!({"workspaceId":target}),
                )
            }),
            Box::new(|request| {
                let result = last_tool_result_json(request).unwrap();
                assert_eq!(result["bot"]["displayName"], "Project observation sentinel");
                sse_tool_call("bus-once", "list_local_bots", &json!({}))
            }),
            Box::new(|request| {
                let value = last_tool_result_json(request).unwrap();
                assert!(value["bots"].is_array(), "{value}");
                for name in [
                    "list_project_bots",
                    "inspect_project_bot",
                    "list_local_bots",
                    "create_routine",
                    "post_reply",
                ] {
                    assert!(request["tools"].to_string().contains(name), "{name}");
                }
                let messages = request["messages"].as_array().unwrap();
                for name in [
                    "list_project_bots",
                    "inspect_project_bot",
                    "list_local_bots",
                ] {
                    let id = messages
                        .iter()
                        .flat_map(|row| row["tool_calls"].as_array().into_iter().flatten())
                        .find(|call| call["function"]["name"] == name)
                        .unwrap()["id"]
                        .clone();
                    assert!(messages.iter().any(|row| row["tool_call_id"] == id));
                }
                sse_tool_call(
                    "reply-once",
                    "post_reply",
                    &json!({"text":"Project observation sentinel is active."}),
                )
            }),
            Box::new(|request| {
                let messages = request["messages"].as_array().unwrap();
                assert!(messages.iter().any(|row| row["role"] == "assistant"
                    && row["content"] == "Project observation sentinel is active."));
                assert!(!messages.iter().any(|row| row["role"] == "tool"));
                sse_text("This is a fresh reply.")
            }),
        ]);
        let cancel = CancellationToken::new();
        let model = mock_model(&server.endpoint);
        let tick = host
            .tick_foreground(workspace, &model, json!({}), &cancel)
            .await
            .unwrap();
        assert!(matches!(
            tick.last_turn.unwrap().end,
            crate::TurnEndKind::ReplyCommitted { .. }
        ));
        let reply = host
            .find_reply_for_input(workspace, "observe-projects")
            .unwrap()
            .unwrap();
        assert_eq!(reply["meta"]["crossProjectObservation"], true);
        assert!(
            reply["content"]
                .as_str()
                .unwrap()
                .contains("Project observation sentinel")
        );
        let main = host.logical_main(&global.profile).unwrap();
        assert!(
            !home
                .path()
                .join("conversations")
                .join(format!("{main}.jsonl"))
                .exists()
        );
        let db = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let private:String=db.query_row("SELECT group_concat(record_json) FROM foreground_execution_records WHERE logical_conversation_id=?",[&main],|r|r.get(0)).unwrap();
        assert!(private.contains("cross_project_observation"));
        let visible = host
            .directory()
            .read_interactions(workspace, 50, None)
            .unwrap()
            .messages;
        assert_eq!(
            visible
                .iter()
                .filter(|m| m["kind"] == "agent_reply"
                    && m["content"] == "Project observation sentinel is active.")
                .count(),
            1
        );
        assert!(
            !json!(visible)
                .to_string()
                .contains(r#""displayName":"Project observation sentinel""#)
        );
        assert!(!home.path().join("memory/episodes.jsonl").exists());
        assert!(
            !home
                .path()
                .join("projects")
                .join(workspace)
                .join("memory")
                .exists()
        );
        host.submit_user_input(workspace, "fresh-turn", "Hello again", None)
            .unwrap();
        host.tick_foreground(workspace, &model, json!({}), &cancel)
            .await
            .unwrap();
        assert_eq!(server.requests.lock().unwrap().len(), 5);

        let regular = start_mock_server(vec![Box::new(|request| {
            let tools = request["tools"].to_string();
            for name in [
                "list_project_bots",
                "inspect_project_bot",
                "create_project_bot",
            ] {
                assert!(!tools.contains(name));
            }
            sse_text("Ordinary project response.")
        })]);
        host.submit_user_input(
            &ordinary.workspace_id,
            "ordinary-turn",
            "Hello from this project",
            None,
        )
        .unwrap();
        host.tick_foreground(
            &ordinary.workspace_id,
            &mock_model(&regular.endpoint),
            json!({}),
            &cancel,
        )
        .await
        .unwrap();
        assert_eq!(regular.requests.lock().unwrap().len(), 1);
        assert!(
            CAPABILITIES
                .iter()
                .all(|capability| !crate::verifier::WORKER_CAPABILITY_CEILING.contains(capability))
        );
    }

    #[tokio::test]
    async fn global_tools_create_requires_once_and_records_real_evidence() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
        let tools = setup(&host, true);
        let sandbox = home.path().join("global-workspace");
        let path = root.path().canonicalize().unwrap();
        std::fs::write(sandbox.join("example.txt"), "private sandbox text").unwrap();
        let store = PolicyStore::new(home.path());
        let managed_root = path.join("managed");
        std::fs::write(
            home.path().join("settings.json"),
            json!({"projectAgent":{"managedRoot":managed_root}}).to_string(),
        )
        .unwrap();
        for (index, decision) in [
            LocalPermissionDecision::Deny,
            LocalPermissionDecision::ApproveSession,
            LocalPermissionDecision::Cancel,
            LocalPermissionDecision::Approve,
            LocalPermissionDecision::Approve,
        ]
        .into_iter()
        .enumerate()
        {
            if index == 1 {
                let before = store.read_existing(&tools.workspace_id).unwrap();
                store
                    .update_existing(
                        &tools.workspace_id,
                        before.revision,
                        LocalAccessLevel::FullLocal,
                        &now_iso(),
                    )
                    .unwrap();
            }
            let runtime = NativeConversationRuntime::new(
                home.path(),
                crate::verifier::delegated_access(home.path(), &tools.workspace_id).unwrap(),
            );
            let prompts = Arc::new(Mutex::new(Vec::new()));
            let mut approval = Review {
                decision,
                prompts: Arc::clone(&prompts),
            };
            let turn = format!("review-turn-{index}");
            let lease = || host.holds_lease(&tools.workspace_id);
            let allowlist = [CREATE, LIST, INSPECT, "local.file.read"].map(str::to_owned);
            let cancel = CancellationToken::new();
            let ctx =
                super::super::logical::LogicalTurn::fixture(&host, &tools.workspace_id, &turn);
            let runtime = runtime.with_foreground_session(Some(ctx.session.clone()));
            let mut native = runtime
                .begin_direct_turn_with_providers(
                    DirectTurnOptions {
                        workspace_id: &tools.workspace_id,
                        workspace: &sandbox,
                        conversation_id: &tools.conversation_id,
                        turn_id: &turn,
                        host_epoch: &tools.epoch,
                        holds_lease: &lease,
                        allowlist: &allowlist,
                    },
                    &mut approval,
                    None,
                    &cancel,
                    vec![Box::new(tools.clone())],
                )
                .await
                .unwrap();
            native.require_global_local_approval();
            if index == 0 {
                let read = native
                    .execute(ModelToolCall {
                        name: "read_file".into(),
                        arguments: json!({"path":"example.txt"}),
                        native_chat: None,
                    })
                    .await
                    .unwrap();
                assert_eq!(read.result["status"], "success");
                assert!(prompts.lock().unwrap().is_empty());
                let list = native
                    .execute(ModelToolCall {
                        name: "list_project_bots".into(),
                        arguments: json!({}),
                        native_chat: None,
                    })
                    .await
                    .unwrap();
                assert_eq!(list.result["status"], "success");
                assert_eq!(list.result["output"]["items"], json!([]));
            }
            let args = if index == 4 {
                json!({"mode":"managed","displayName":"Native reports"})
            } else {
                json!({"mode":"bind","folderPath":path,"displayName":"Reviewed"})
            };
            let receipt = native
                .execute_with_id(
                    format!("create-{index}"),
                    ModelToolCall {
                        name: "create_project_bot".into(),
                        arguments: args,
                        native_chat: None,
                    },
                )
                .await
                .unwrap();
            native.finish().await.unwrap();
            ctx.close_fixture();
            let prompts = prompts.lock().unwrap();
            assert_eq!(prompts.len(), 1);
            assert_eq!(prompts.last().unwrap()["approval"]["planId"], Value::Null);
            assert_eq!(
                prompts.last().unwrap()["approval"]["sessionId"],
                Value::Null
            );
            let count = host.registry().diagnostic_snapshot().unwrap().len();
            if index >= 3 {
                assert_eq!(receipt.result["output"]["ok"], true, "{:?}", receipt.result);
                let workspace = receipt.result["output"]["workspaceId"].as_str().unwrap();
                assert!(is_uuid_v4(workspace));
                let expected_path = if index == 4 {
                    managed_root.join(format!("bot-{}", &workspace[..8]))
                } else {
                    path.clone()
                };
                assert_eq!(
                    prompts.last().unwrap()["scopes"][0]["path"],
                    expected_path.to_string_lossy().as_ref()
                );
                assert_eq!(
                    prompts.last().unwrap()["scopes"][0]["displayName"],
                    if index == 4 {
                        "Native reports"
                    } else {
                        "Reviewed"
                    }
                );
                assert_eq!(count, index - 1);
                assert_eq!(
                    receipt.result["output"]["path"],
                    expected_path.to_string_lossy().as_ref()
                );
                assert_eq!(
                    receipt.result["output"]["displayName"],
                    if index == 4 {
                        "Native reports"
                    } else {
                        "Reviewed"
                    }
                );
                assert!(expected_path.is_dir());
                assert!(prompts.last().unwrap()["scopes"][0]["avatar"].is_object());
                assert!(receipt.result["evidence"]["permissionGrantId"].is_string());
                assert!(!receipt.evidence_ref.is_empty());
                assert_eq!(
                    store.read_existing(workspace).unwrap().access_level,
                    LocalAccessLevel::AskBeforeLocal
                );
                assert_eq!(
                    tools
                        .prepare_creation(json!({"mode":"bind","folderPath":path}))
                        .unwrap()
                        .conflict(home.path())
                        .unwrap()
                        .unwrap()["code"],
                    "ALREADY_BOUND"
                );
            } else {
                assert_eq!(
                    prompts.last().unwrap()["scopes"][0]["path"],
                    path.to_string_lossy().as_ref()
                );
                assert_eq!(count, 1);
                assert_ne!(receipt.result["status"], "success");
            }
        }
    }

    #[test]
    fn global_tools_bind_rejects_protected_paths_and_rechecks_approval_target() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
        let tools = setup(&host, true);
        let sandbox = home.path().join("global-workspace");
        let child = sandbox.join("nested");
        std::fs::create_dir(&child).unwrap();
        let data = home.path().canonicalize().unwrap();
        let volume_root = data.ancestors().last().unwrap().to_path_buf();
        let user = {
            #[allow(deprecated)]
            std::env::home_dir().unwrap()
        };
        for path in [&data, &volume_root, &user, &sandbox, &child] {
            let result = tools.prepare_creation(json!({"mode":"bind","folderPath":path}));
            assert!(
                matches!(result,Err(error) if error.code=="PROTECTED_PATH"),
                "{path:?}"
            );
        }
        let folder = root.path().join("target");
        std::fs::create_dir(&folder).unwrap();
        #[cfg(unix)]
        {
            let alias = root.path().join("alias");
            std::os::unix::fs::symlink(&sandbox, &alias).unwrap();
            assert!(
                matches!(tools.prepare_creation(json!({"mode":"bind","folderPath":alias})),Err(error) if error.code=="PROTECTED_PATH")
            );
            let proposal = tools
                .prepare_creation(json!({"mode":"bind","folderPath":folder}))
                .unwrap();
            std::fs::rename(&folder, root.path().join("former")).unwrap();
            std::fs::create_dir(&folder).unwrap();
            let lock = host.registry().lock().unwrap();
            assert_eq!(
                proposal.commit(&host, &lock).unwrap_err().code,
                "PATH_CHANGED"
            );
        }
    }
}
