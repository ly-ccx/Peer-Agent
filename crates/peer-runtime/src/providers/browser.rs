//! Public browser argument records contain only fields that can be safely replayed as context.
pub mod control;
pub mod upload;
use peer_protocol::browser::BrowserCapability;
use serde_json::{Value, json};

pub fn argument_record(capability: &str, args: &Value) -> Option<Value> {
    let cap = BrowserCapability::from_id(capability)?;
    let mut record = json!({});
    if let Some(action) = args["action"].as_str().filter(|action| {
        matches!(
            *action,
            "open"
                | "close"
                | "pause"
                | "resume"
                | "click"
                | "canvas_click"
                | "double_click"
                | "type"
                | "key"
                | "check"
                | "select"
                | "drag"
                | "accept"
                | "dismiss"
                | "upload"
                | "download"
                | "publish_download"
        )
    }) {
        record["action"] = json!(action);
    }
    if let Some(url) = args
        .get("url")
        .or_else(|| args.get("origin"))
        .and_then(Value::as_str)
        .and_then(|s| reqwest::Url::parse(s).ok())
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
    {
        record["origin"] = json!(url.origin().ascii_serialization());
    }
    if let Some(handle) = args["ref"].as_str().filter(|s| {
        s.strip_prefix("@e")
            .is_some_and(|n| !n.is_empty() && n.len() <= 9 && n.bytes().all(|b| b.is_ascii_digit()))
    }) {
        record["ref"] = json!(handle);
    }
    if cap == BrowserCapability::Session
        && let Some(kind) = args["targetKind"].as_str().filter(|s| {
            matches!(
                *s,
                "embedded_workbench" | "managed_isolated" | "explicit_attach"
            )
        })
    {
        record["targetKind"] = json!(kind);
        if let Some(id) = args["selectionId"]
            .as_str()
            .and_then(|v| uuid::Uuid::parse_str(v).ok())
        {
            record["selectionId"] = json!(id.to_string());
        }
    }
    if args["localPreview"] == true {
        record["localPreview"] = json!(true);
    }
    if cap == BrowserCapability::Interact && args["submit"] == true {
        record["submit"] = json!(true);
    }
    if cap == BrowserCapability::Dialog
        && let Some(id) = args["dialogId"]
            .as_str()
            .and_then(|s| uuid::Uuid::parse_str(s).ok())
    {
        record["dialogId"] = json!(id.to_string());
    }
    if cap == BrowserCapability::Transfer && record["action"] == "publish_download" {
        if let Some(id) = args["transferRef"]
            .as_str()
            .and_then(|s| uuid::Uuid::parse_str(s).ok())
        {
            record["transferRef"] = json!(id.to_string());
        }
        if let Some(hash) = args["sha256"]
            .as_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            record["sha256"] = json!(hash);
        }
        if args["confirmExecutable"] == true {
            record["confirmExecutable"] = json!(true);
        }
    }
    Some(record)
}

/// Signed provider calls are immutable. Validate the actual replayed arguments;
/// operational values that are safe on the wire can still be omitted from durable previews.
pub(crate) fn private_replay_arguments(cap: BrowserCapability, args: &Value) -> bool {
    let Some(fields) = args.as_object() else {
        return true;
    };
    let record = argument_record(cap.names().1, args).expect("recognized browser capability");
    fields.iter().any(|(name, value)| {
        if record.get(name) == Some(value) {
            return false;
        }
        match name.as_str() {
            "url" | "origin" => value
                .as_str()
                .and_then(|s| reqwest::Url::parse(s).ok())
                .is_none_or(|u| {
                    !matches!(u.scheme(), "http" | "https")
                        || u.host().is_none()
                        || u.query().is_some()
                        || u.fragment().is_some()
                        || !u.username().is_empty()
                        || u.password().is_some()
                }),
            "profileId" => !value
                .as_str()
                .and_then(|s| s.strip_prefix("managed-"))
                .is_some_and(|suffix| {
                    suffix.len() == 16 && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
                }),
            "targetKey" => value != "page",
            "frame" => !value
                .as_str()
                .and_then(|tag| tag.strip_prefix('f'))
                .is_some_and(|id| {
                    !id.is_empty() && id.len() <= 9 && id.bytes().all(|b| b.is_ascii_digit())
                }),
            "captureCallId" => !value.as_str().is_some_and(|s| {
                s.strip_prefix("tc-")
                    .or_else(|| s.strip_prefix("call-"))
                    .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id))
            }),
            "snapshotRev" | "timeoutMs" | "x" | "y" => !value.is_i64(),
            "localPreview" | "headed" | "checked" | "submit" | "screenshot"
            | "confirmExecutable" => !value.is_boolean(),
            "key" => !value.as_str().is_some_and(|s| {
                matches!(
                    s,
                    "Enter"
                        | "Escape"
                        | "Tab"
                        | "ArrowLeft"
                        | "ArrowRight"
                        | "ArrowUp"
                        | "ArrowDown"
                        | "Backspace"
                        | "Delete"
                        | "Home"
                        | "End"
                        | " "
                )
            }),
            // These fields may contain user or page input even when the call is rejected.
            _ => true,
        }
    })
}

use super::{
    CapabilityProvider, EffectAdmission, EffectFuture, EffectOutcome, HostError, HostShellRisk,
    PreparedEffect, ProviderCall, ProviderPermission,
};
use peer_browser::{
    BrowserError, CancellationToken, TargetKind,
    action::{Action, ActionTarget},
    egress::{EgressGrant, OriginAdmission},
    managed::{Owner, TargetManager, Visibility},
};
use peer_protocol::{ExecutionResourceScope, browser::BrowserOriginScope};
use peer_store::vault_rules::browser::destination;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};

type BrowserOwners = std::collections::HashMap<(PathBuf, Owner), Weak<TargetManager>>;
static OPEN_TARGETS: LazyLock<Mutex<BrowserOwners>> = LazyLock::new(Mutex::default);

pub(crate) fn bound_target_kind(home: &Path, owner: Owner, profile: &str) -> Option<TargetKind> {
    let manager = OPEN_TARGETS
        .lock()
        .ok()?
        .get(&(home.to_owned(), owner.clone()))?
        .upgrade()?;
    let target = manager.target(&owner).ok()?;
    (target.profile_id() == profile).then_some(target.kind())
}

pub(crate) struct BrowserCallAuthority {
    pub bot: String,
    pub stream_id: String,
    pub generation: u64,
    pub prompted: bool,
    pub grant: String,
    pub rule: Option<(String, u64)>,
    pub related_origins: Vec<peer_store::vault_rules::browser::RelatedOriginGrant>,
}

pub(crate) fn related_origins(
    args: &Value,
    kind: TargetKind,
) -> Result<Vec<(BrowserOriginScope, bool)>, HostError> {
    let invalid = HostError("tool_arguments_invalid");
    let Some(entries) = args.get("relatedOrigins") else {
        return Ok(Vec::new());
    };
    let entries = entries.as_array().filter(|v| v.len() <= 8).ok_or(invalid)?;
    let profile = args["profileId"].as_str().ok_or(invalid)?;
    let primary_url = args
        .get("url")
        .or_else(|| args.get("origin"))
        .and_then(Value::as_str)
        .ok_or(invalid)?;
    let primary = destination(primary_url, kind, profile).map_err(|_| invalid)?;
    let mut origins = Vec::with_capacity(entries.len());
    for entry in entries {
        let values = entry.as_object().ok_or(invalid)?;
        if values
            .keys()
            .any(|k| !matches!(k.as_str(), "origin" | "localPreview"))
        {
            return Err(invalid);
        }
        let raw = entry["origin"].as_str().ok_or(invalid)?;
        let url = reqwest::Url::parse(raw).map_err(|_| invalid)?;
        let (_, authority) = raw.split_once("://").ok_or(invalid)?;
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        if authority.contains('/') || url.query().is_some() || url.fragment().is_some() {
            return Err(invalid);
        }
        let scope = destination(raw, kind, profile).map_err(|_| invalid)?;
        if scope == primary || origins.iter().any(|(other, _)| *other == scope) {
            return Err(invalid);
        }
        let preview = match entry.get("localPreview") {
            Some(value) => value.as_bool().ok_or(invalid)?,
            None => false,
        };
        if !peer_store::vault_rules::browser::origin_address_allowed(&scope, preview) {
            return Err(HostError("browser_origin_denied"));
        }
        origins.push((scope, preview));
    }
    Ok(origins)
}
#[derive(Default)]
pub struct BrowserProvider {
    classic_conversation: Option<String>,
    classic: bool,
    pub(super) targets: Arc<TargetManager>,
}

impl BrowserProvider {
    pub fn classic() -> Self {
        Self {
            classic: true,
            ..Self::default()
        }
    }
    pub fn classic_for(conversation: &str) -> Self {
        Self {
            classic_conversation: Some(conversation.to_owned()),
            ..Self::classic()
        }
    }
    pub fn available() -> bool {
        TargetManager::available()
    }
}

enum BrowserCompletion {
    Output(Value),
    StaleObservation(Value),
}

struct BrowserEffect {
    classic: bool,
    workspace: PathBuf,
    upload: Option<upload::PreparedUpload>,
    cap: BrowserCapability,
    args: Value,
    targets: Arc<TargetManager>,
    home: PathBuf,
    port: Option<EffectAdmission>,
}

fn schema(cap: BrowserCapability) -> Value {
    use BrowserCapability::*;
    let mut properties = json!({"targetKey":{"type":"string","maxLength":80}});
    let mut required = vec![];
    if cap == Session {
        properties["action"] = json!({"type":"string","enum":["open","close","pause"]});
        properties["targetKind"] = json!({"type":"string","enum":["managed_isolated","embedded_workbench","explicit_attach"]});
        properties["selectionId"] = json!({"type":"string","description":"One-time selection ID issued by the local browser controls."});
        properties["headed"] = json!({"type":"boolean"});
        required.push("action");
    } else {
        if cap == Observe {
            properties["region"] = json!({"type":"array","description":"Frame-local CSS viewport rectangle [x,y,width,height].","items":{"type":"number"},"minItems":4,"maxItems":4});
            properties["offset"] = json!({"type":"integer","minimum":0,"maximum":1048576});
            properties["limit"] = json!({"type":"integer","minimum":1,"maximum":4096});
            properties["planId"] = json!({"type":"string","maxLength":200,"description":"With screenshot=true, bind the approved masked image to a UI delivery plan in this conversation."});
            properties["screenshot"] = json!({"type":"boolean"});
        }
        properties["localPreview"] = json!({"type":"boolean","description":"Request explicit access to this exact managed local preview endpoint."});
        properties["profileId"] = json!({"type":"string"});
        let dest = if cap == Navigate { "url" } else { "origin" };
        properties[dest] = json!({"type":"string"});
        required.extend(["profileId", dest]);
    }
    if matches!(cap, Interact | Scroll | Hover | Transfer) {
        properties["ref"] = json!({"type":"string"});
        properties["snapshotRev"] = json!({"type":"integer","minimum":1});
        if cap != Scroll && cap != Transfer {
            required.extend(["ref", "snapshotRev"]);
        }
    }
    for key in match cap {
        Interact => &["action", "text", "key", "option", "toRef"][..],
        Wait => &["condition", "text", "selector", "frame"][..],
        Observe => &["frame", "selector"][..],
        Dialog => &["action", "dialogId", "promptText"][..],
        Transfer => &[
            "action",
            "path",
            "url",
            "transferRef",
            "sha256",
            "captureCallId",
        ][..],
        _ => &[],
    } {
        properties[*key] = json!({"type":"string"});
    }
    if cap == Transfer {
        properties["confirmExecutable"] = json!({"type":"boolean"});
    }
    if matches!(cap, Navigate | Observe | Interact | Scroll | Hover | Wait) {
        properties["relatedOrigins"] = json!({"type":"array","maxItems":8,
            "description":"Additional exact origins required for a child frame or redirect. Core reviews each origin independently before dispatch.",
            "items":{"type":"object","required":["origin"],"additionalProperties":false,
            "properties":{"origin":{"type":"string"},"localPreview":{"type":"boolean"}}}});
    }
    if cap == Scroll {
        for key in ["x", "y"] {
            properties[key] = json!({"type":"integer"});
        }
    }
    if cap == Interact {
        properties["captureCallId"] = json!({"type":"string"});
        for key in ["x", "y", "imageWidth", "imageHeight"] {
            properties[key] = json!({"type":"integer"});
        }
        for key in ["submit", "checked"] {
            properties[key] = json!({"type":"boolean"});
        }
    }
    if cap == Wait {
        properties["timeoutMs"] = json!({"type":"integer","minimum":1,"maximum":30000});
    }
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
impl CapabilityProvider for BrowserProvider {
    fn legacy_screenshot(&self, workspace: &Path, args: &Value) -> Result<Value, HostError> {
        let conversation = self
            .classic_conversation
            .as_ref()
            .ok_or(HostError("legacy_browser_target_unavailable"))?;
        if !args
            .as_object()
            .is_some_and(|map| map.keys().all(|k| k == "planId"))
        {
            return Err(HostError("tool_arguments_invalid"));
        }
        let bot = peer_store::vault_rules::browser::classic_owner(workspace, conversation)
            .map_err(|_| HostError("legacy_browser_target_unavailable"))?;
        let target = self
            .targets
            .target(&Owner {
                bot,
                conversation: conversation.clone(),
                target_key: "page".into(),
            })
            .map_err(|_| HostError("legacy_browser_target_unavailable"))?;
        if target.kind() != TargetKind::EmbeddedWorkbench {
            return Err(HostError("legacy_browser_target_unavailable"));
        }
        let mut mapped = json!({"screenshot":true,"targetKey":"page","origin":target.supervisor.main_origin()
            .map_err(|_| HostError("legacy_browser_target_unavailable"))?,"profileId":target.profile_id()});
        if let Some(plan) = args.get("planId") {
            mapped["planId"] = plan.clone();
        }
        Ok(mapped)
    }

    fn browser_manager(&self) -> Option<Arc<TargetManager>> {
        Some(self.targets.clone())
    }
    fn manifests(&self) -> Vec<(String, Value)> {
        BrowserCapability::ALL.into_iter().map(|cap| {
            let (name,id) = cap.names();
            let risk = if cap.persistent_on_managed_origin() {"L2_external_read"}else{"L3_external_write"};
            (name.into(),json!({"capabilityId":id,"name":name,"displayName":name,"description":description(cap),
              "providerId":"peer-browser","source":"native","locality":"local","health":"needs_permission",
              "riskLevel":risk,"dataLevel":"D2_sensitive","inputSchema":schema(cap),
              "permissionPolicy":{"kind":"browser-origin","required":true},
              "runtime":{"executor":"local-tool-host","executorCapabilityId":id},"modeScopes":["chat","goal","project_agent"]}))
        }).collect()
    }
    fn prepare(
        &mut self,
        id: &str,
        args: Value,
        workspace: &Path,
        home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        let cap = BrowserCapability::from_id(id).ok_or(HostError("tool_not_projected"))?;
        if self.classic && cap == BrowserCapability::Transfer && args["action"] == "upload" {
            return Err(HostError("CLASSIC_UPLOAD_UNAVAILABLE"));
        }
        let definition = schema(cap);
        let valid = args.as_object().is_some_and(|args| {
            args.iter().all(
                |(k, v)| match definition["properties"][k]["type"].as_str() {
                    Some("string") => v.as_str().is_some_and(|s| s.len() <= 16384),
                    Some("integer") => v.is_i64(),
                    Some("boolean") => v.is_boolean(),
                    Some("array") => {
                        matches!(k.as_str(), "relatedOrigins" | "region") && v.is_array()
                    }
                    _ => false,
                },
            ) && definition["required"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| args.contains_key(v.as_str().unwrap()))
        });
        if !valid
            || args.get("planId").is_some_and(|plan| {
                args["screenshot"] != true
                    || !plan.as_str().is_some_and(|id| {
                        !id.is_empty()
                            && id.len() <= 200
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                    })
            })
        {
            return Err(HostError("tool_arguments_invalid"));
        }
        // Origin shape validation precedes binding. Permission admission resolves the actual kind.
        related_origins(&args, TargetKind::ManagedIsolated)?;
        let upload = if cap == BrowserCapability::Transfer && args["action"] == "upload" {
            let path = args["path"]
                .as_str()
                .filter(|p| !p.is_empty())
                .ok_or(HostError("tool_arguments_invalid"))?;
            let path = workspace.join(path);
            Some(upload::PreparedUpload::new(home, &path)?)
        } else {
            None
        };
        Ok(Box::new(BrowserEffect {
            classic: self.classic,
            workspace: workspace.to_owned(),
            upload,
            cap,
            args,
            targets: self.targets.clone(),
            home: home.into(),
            port: None,
        }))
    }
}
fn description(cap: BrowserCapability) -> &'static str {
    use BrowserCapability::*;
    match cap {
        Session => "Open, pause or close an owned temporary Chromium profile.",
        Navigate => "Navigate the owned page to an approved HTTP(S) destination.",
        Observe => "Read a bounded untrusted accessibility snapshot and fresh element references.",
        Scroll => "Scroll the viewport or a referenced container by CSS pixels.",
        Hover => "Move the pointer over a referenced element.",
        Wait => {
            "Wait for visible or absent text, a visible or hidden selector, network idle, or completed navigation in an approved page."
        }
        Interact => "Act on a current browser element with one-time approval.",
        Dialog => "Accept or dismiss the pending native dialog with one-time approval.",
        Transfer => "Request an approved browser file transfer.",
    }
}

fn image_gate(
    policy: &peer_store::PolicyStore,
    owner: &Owner,
    workspace: &Path,
) -> Result<peer_store::vault_rules::browser::BrowserImageGate, BrowserError> {
    if peer_store::vault_rules::browser::is_classic_owner(&owner.bot) {
        policy.classic_image_gate(workspace, &owner.conversation)
    } else {
        policy.browser_image_gate(&owner.bot)
    }
    .map_err(|_| BrowserError::OriginDenied)
}

struct CanvasCapture {
    workspace: PathBuf,
    home: PathBuf,
    call: String,
    manifest: peer_store::ToolArtifactRef,
}
impl CanvasCapture {
    fn check(&self, owner: &Owner, scope: &BrowserOriginScope) -> Result<(), BrowserError> {
        let policy = peer_store::PolicyStore::new(&self.home);
        let binding = image_gate(&policy, owner, &self.workspace)
            .and_then(|gate| {
                gate.resolve(&owner.bot, &owner.conversation, &self.call)
                    .map_err(|_| BrowserError::OriginDenied)
            })
            .map_err(|_| BrowserError::OriginDenied)?;
        if &binding.origin != scope || binding.artifact != self.manifest {
            return Err(BrowserError::OriginDenied);
        }
        Ok(())
    }
}
struct Grant {
    canvas: Option<CanvasCapture>,
    owner: Owner,
    scope: BrowserOriginScope,
    port: EffectAdmission,
    expires: tokio::time::Instant,
    cancel: CancellationToken,
    submit: bool,
    preview: std::collections::BTreeSet<std::net::IpAddr>,
    related_origins: Vec<peer_store::vault_rules::browser::RelatedOriginGrant>,
}

fn preview_addresses(
    scope: &BrowserOriginScope,
    approved: bool,
) -> std::collections::BTreeSet<std::net::IpAddr> {
    let mut addresses = std::collections::BTreeSet::new();
    if approved {
        if scope.host == "localhost" {
            addresses.extend([
                std::net::Ipv4Addr::LOCALHOST.into(),
                std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            ]);
        } else if let Ok(ip) = scope
            .host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
        {
            addresses.insert(ip);
        }
    }
    addresses
}
#[async_trait::async_trait]
impl OriginAdmission for Grant {
    async fn check(
        &self,
        owner: &Owner,
        scope: &BrowserOriginScope,
        method: &str,
    ) -> Result<EgressGrant, BrowserError> {
        if owner != &self.owner
            || self.cancel.is_cancelled()
            || !(matches!(method, "GET" | "HEAD" | "CONNECT") || self.submit && method == "POST")
        {
            return Err(BrowserError::OriginDenied);
        }
        if let Some(capture) = &self.canvas {
            capture.check(owner, &self.scope)?;
        }
        let preview_addresses = if scope == &self.scope {
            self.preview.clone()
        } else {
            if !matches!(method, "GET" | "HEAD" | "CONNECT") {
                return Err(BrowserError::OriginDenied);
            }
            let related = self
                .related_origins
                .iter()
                .find(|r| &r.origin == scope)
                .ok_or(BrowserError::OriginDenied)?;
            preview_addresses(scope, related.local_preview)
        };
        self.port
            .check()
            .await
            .map_err(|_| BrowserError::OriginDenied)?;
        Ok(EgressGrant {
            scope: scope.clone(),
            preview_addresses,
            revoked: self.cancel.clone(),
            expires: self.expires,
        })
    }
}

impl PreparedEffect for BrowserEffect {
    fn args(&self) -> &Value {
        &self.args
    }
    fn permission(&self) -> ProviderPermission {
        ProviderPermission::External
    }
    fn risk(&self) -> Option<HostShellRisk> {
        Some(
            if self.cap.persistent_on_managed_origin()
                && self.args["targetKind"] != "explicit_attach"
                && self.args["profileId"]
                    .as_str()
                    .and_then(|id| self.targets.profile_kind(id))
                    != Some(TargetKind::ExplicitAttach)
            {
                HostShellRisk::ExternalRead
            } else {
                HostShellRisk::ExternalWrite
            },
        )
    }
    fn requires_once_approval(&self) -> bool {
        self.classic
            || self.args["profileId"]
                .as_str()
                .and_then(|id| self.targets.profile_kind(id))
                .is_some_and(|kind| kind != TargetKind::ManagedIsolated)
            || self.cap == BrowserCapability::Session
            || !self.cap.persistent_on_managed_origin()
    }
    fn requires_scoped_approval(&self) -> bool {
        !self.requires_once_approval()
    }
    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError> {
        Ok(self
            .upload
            .iter()
            .map(upload::PreparedUpload::scope)
            .collect())
    }
    fn admission(&mut self, port: EffectAdmission) {
        self.port = Some(port);
    }
    fn start(
        mut self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        let port = self
            .port
            .take()
            .ok_or(HostError("execution_admission_closed"))?;
        let authority = call
            .browser_owner
            .ok_or(HostError("browser_owner_unavailable"))?;
        let owner = Owner {
            bot: authority.bot.clone(),
            conversation: call.conversation,
            target_key: self.args["targetKey"].as_str().unwrap_or("page").to_owned(),
        };
        Ok(Box::pin(async move {
            if let Err(e) = port.check().await {
                return EffectOutcome::not_dispatched(e.0);
            }
            let running = self.run(owner.clone(), authority, call.tool_call, port, &cancel);
            tokio::pin!(running);
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    // Close write admission before polling the interrupted action again.
                    // Keep its original receipt alive throughout the drain.
                    if let Ok(target) = self.targets.target(&owner) {
                        let (_, result) = tokio::join!(biased;
                            target.pause_and_drain(Duration::from_millis(300)),
                            running
                        );
                        result
                    } else {
                        running.await
                    }
                }
                result = &mut running => result,
            };
            match result {
                Ok(BrowserCompletion::Output(v)) => EffectOutcome {
                    status: "success",
                    artifacts: v["goalArtifactRef"]
                        .as_str()
                        .map(str::to_owned)
                        .into_iter()
                        .collect(),
                    output: v,
                    error: None,
                    input_diagnostic: None,
                    ended: true,
                    materialization: None,
                    not_dispatched: false,
                },
                Ok(BrowserCompletion::StaleObservation(observation)) => {
                    let mut outcome = EffectOutcome::failed("STALE_ELEMENT_REF");
                    outcome.output = json!({"observation": observation});
                    outcome
                }
                Err(BrowserError::Unknown) => {
                    let mut o = EffectOutcome::failed("execution_outcome_unknown");
                    o.ended = false;
                    o
                }
                Err(e) => EffectOutcome::failed(error_code(e)),
            }
        }))
    }
}
pub fn error_code(e: BrowserError) -> &'static str {
    use BrowserError::*;
    match e {
        TargetKindUnavailable => "TARGET_KIND_UNAVAILABLE",
        BrowserUnavailable => "BROWSER_UNAVAILABLE",
        ProfileUnavailable => "BROWSER_PROFILE_UNAVAILABLE",
        GuiUnavailable => "HEADED_UNAVAILABLE",
        UnsupportedCapability => "UNSUPPORTED_CAPABILITY",
        Cancelled => "CANCELLED",
        Timeout => "BROWSER_TIMEOUT",
        Disconnected => "BROWSER_DISCONNECTED",
        EventContinuityLost => "OBSERVATION_INVALIDATED",
        StaleElementRef => "STALE_ELEMENT_REF",
        Paused => "BROWSER_PAUSED",
        Busy => "BROWSER_BUSY",
        Unknown => "execution_outcome_unknown",
        NavigationFailed => "BROWSER_NAVIGATION_FAILED",
        OriginDenied => "BROWSER_ORIGIN_DENIED",
        UnstableOrObstructed => "ELEMENT_UNAVAILABLE",
        SensitiveControl => "SENSITIVE_CONTROL",
        TransferRequired => "BROWSER_TRANSFER_REQUIRED",
        Protocol => "BROWSER_INPUT_INVALID",
        CleanupIncomplete => "BROWSER_CLEANUP_INCOMPLETE",
    }
}
impl BrowserEffect {
    async fn run(
        &self,
        owner: Owner,
        authority: BrowserCallAuthority,
        tool_call: String,
        port: EffectAdmission,
        cancel: &CancellationToken,
    ) -> Result<BrowserCompletion, BrowserError> {
        use BrowserCapability::*;
        let generation = authority.generation;
        let args = &self.args;
        if self.cap == Session {
            return match args["action"].as_str() {
                Some("open") => {
                    use peer_browser::host_bridge::DesktopRegistration;
                    let kind = match args.get("targetKind").and_then(Value::as_str) {
                        Some("explicit_attach") => TargetKind::ExplicitAttach,
                        Some("embedded_workbench") => TargetKind::EmbeddedWorkbench,
                        Some("managed_isolated") => TargetKind::ManagedIsolated,
                        None if self.classic => TargetKind::EmbeddedWorkbench,
                        None if DesktopRegistration::is_foreground(&self.home, &owner, cancel).await? => TargetKind::EmbeddedWorkbench,
                        None => TargetKind::ManagedIsolated,
                        _ => return Err(BrowserError::TargetKindUnavailable),
                    };
                    let visibility = if kind != TargetKind::ManagedIsolated || args["headed"] == true { Visibility::Headed } else { Visibility::Headless };
                    let root = if kind == TargetKind::EmbeddedWorkbench { self.home.clone() } else { self.home.join("project-runtime/browser-profiles") };
                    let target = if let Some(id)=args["selectionId"].as_str() {
                        if !authority.prompted || port.confined_reads {return Err(BrowserError::OriginDenied);}
                        match control::claim(&self.home,&owner,id,kind,&tool_call,&authority.grant)? {
                            control::Choice::Attached(tab)=>{
                                let target = self.targets.open_external(owner.clone(),&tab,cancel).await?;
                                if let Err(error) = control::opened_external(id,target.profile_id()) {
                                    tab.disconnect();
                                    return Err(error);
                                }
                                target
                            },
                            control::Choice::Named(profile)=>self.targets.open_selected(&root,owner.clone(),kind,visibility,Some((&peer_browser::named_profile::ProfileCatalog::new(&self.home),&owner.bot,&profile)),cancel).await?,
                        }
                    }else{self.targets.open(&root, owner.clone(), kind, visibility, cancel).await?};
                    let mut owners = OPEN_TARGETS.lock().map_err(|_| BrowserError::Disconnected)?;
                    owners.retain(|_, manager| manager.strong_count() != 0);
                    owners.insert((self.home.clone(), owner.clone()), Arc::downgrade(&self.targets));
                    Ok(
                        json!({"targetKind":target.kind(),"profileId":target.profile_id(),"headed":visibility==Visibility::Headed,"contextCreationMicros":target.supervisor.context_creation_time.as_micros()}),
                    )
                }
                Some("close") => {
                    self.targets.close(&owner).await?;
                    Ok(json!({"closed":true}))
                }
                Some("pause") => {
                    self.targets
                        .target(&owner)?
                        .pause_and_drain(Duration::from_millis(300))
                        .await?;
                    Ok(json!({"paused":true}))
                }
                _ => Err(BrowserError::Protocol),
            }.map(BrowserCompletion::Output);
        }
        let target = self.targets.target(&owner)?;
        if args["profileId"] != target.profile_id() {
            return Err(BrowserError::StaleElementRef);
        }
        let url = args
            .get("url")
            .or_else(|| args.get("origin"))
            .and_then(Value::as_str)
            .ok_or(BrowserError::Protocol)?;
        let scope = destination(url, target.kind(), target.profile_id())
            .map_err(|_| BrowserError::OriginDenied)?;
        let grant_cancel = cancel.child_token();
        let _grant_lifetime = grant_cancel.clone().drop_guard();
        // A numeric preview or localhost must have an exact separately approved Vault rule.
        let persistent = !peer_store::vault_rules::browser::is_classic_owner(&owner.bot)
            && target.kind() == TargetKind::ManagedIsolated
            && peer_store::PolicyStore::new(&self.home)
                .match_vault_rule(
                    &owner.bot,
                    self.cap.names().1,
                    &peer_protocol::vault::VaultScopeConstraint::BrowserOrigin(scope.clone()),
                )
                .map_err(|_| BrowserError::OriginDenied)?
                .is_some_and(|rule| {
                    rule.decision == peer_protocol::vault::VaultRuleDecision::AllowAlways
                });
        let preview = preview_addresses(
            &scope,
            args["localPreview"] == true && (persistent || authority.prompted),
        );
        let submit = self.cap == Interact && args["submit"] == true || self.upload.is_some();
        let mut canvas_metrics = None;
        let canvas = if self.cap == Interact && args["action"] == "canvas_click" {
            let capture = args["captureCallId"]
                .as_str()
                .ok_or(BrowserError::StaleElementRef)?;
            let policy = peer_store::PolicyStore::new(&self.home);
            let gate = image_gate(&policy, &owner, &self.workspace)
                .map_err(|_| BrowserError::OriginDenied)?;
            let binding = gate
                .resolve(&owner.bot, &owner.conversation, capture)
                .map_err(|_| BrowserError::OriginDenied)?;
            if binding.origin != scope {
                return Err(BrowserError::OriginDenied);
            }
            let meta = peer_store::ToolArtifactStore::new(&self.home)
                .browser_image_header(
                    &binding.artifact,
                    &peer_store::browser_image::ImageAccess {
                        owner_bot_id: &owner.bot,
                        conversation_id: &owner.conversation,
                        tool_call_id: capture,
                        grant_active: &|id| id == binding.grant_id,
                    },
                    &|| cancel.is_cancelled(),
                )
                .map_err(|_| BrowserError::StaleElementRef)?;
            if meta.model.is_none()
                || Some(u64::from(meta.model_width)) != args["imageWidth"].as_u64()
                || Some(u64::from(meta.model_height)) != args["imageHeight"].as_u64()
                || meta.capture.document_epoch != target.supervisor.document_epoch()?
            {
                return Err(BrowserError::StaleElementRef);
            }
            canvas_metrics = Some((
                [meta.capture.logical_width, meta.capture.logical_height],
                meta.capture.dpr,
            ));
            Some(CanvasCapture {
                workspace: self.workspace.clone(),
                home: self.home.clone(),
                call: capture.into(),
                manifest: binding.artifact,
            })
        } else {
            None
        };
        target.bind_admission(
            &owner,
            Arc::new(Grant {
                canvas,
                owner: owner.clone(),
                scope: scope.clone(),
                port: port.clone(),
                expires: tokio::time::Instant::now() + Duration::from_secs(40),
                cancel: grant_cancel,
                submit,
                preview,
                related_origins: authority.related_origins.clone(),
            }),
        )?;
        let reference = || -> Result<ActionTarget<'_>, BrowserError> {
            Ok(ActionTarget {
                handle: args["ref"].as_str().ok_or(BrowserError::StaleElementRef)?,
                revision: args["snapshotRev"]
                    .as_u64()
                    .ok_or(BrowserError::StaleElementRef)?,
                grant_generation: generation,
            })
        };
        let result = match self.cap {
            Navigate => {
                target.supervisor.navigate(url, cancel).await?;
                Ok(json!({"documentEpoch":target.supervisor.document_epoch()?}))
            }
            Observe => {
                let plan_id = args.get("planId").and_then(Value::as_str);
                if plan_id.is_some() && target.kind() != TargetKind::EmbeddedWorkbench {
                    return Err(BrowserError::GuiUnavailable);
                }
                let token = target.begin_observation(cancel).await?;
                let obs = target
                    .observe_focused(
                        generation,
                        serde::Deserialize::deserialize(args)
                            .map_err(|_| BrowserError::Protocol)?,
                        cancel,
                    )
                    .await?;
                let mut record = serde_json::to_value(&obs).map_err(|_| BrowserError::Protocol)?;
                let artifacts = peer_store::ToolArtifactStore::new(&self.home);
                let policy = peer_store::PolicyStore::new(&self.home);
                let observation = artifacts
                    .publish_browser_observation(
                        &owner.conversation,
                        obs.archive.as_deref().unwrap_or(&obs.text),
                        &|| cancel.is_cancelled(),
                    )
                    .map_err(|_| BrowserError::ProfileUnavailable)?;
                if obs.truncated {
                    record["artifactRef"] = json!(observation);
                }
                let now = time::OffsetDateTime::now_utc();
                let expires_at = now.unix_timestamp() + 900;
                let binding = peer_store::vault_rules::browser::ImageGrantBinding {
                    grant_id: authority.grant.clone(),
                    workspace_id: owner.bot.clone(),
                    conversation_id: owner.conversation.clone(),
                    tool_call_id: tool_call.clone(),
                    origin: scope,
                    related_origins: authority.related_origins,
                    policy_revision: generation,
                    rule: authority.rule,
                    artifact: observation,
                    expires_at,
                };
                let mut receipt = peer_store::vault_rules::browser::ObservationReceipt {
                    observation: binding,
                    stream_id: authority.stream_id,
                    document_epoch: obs.document_epoch,
                    captured_at: now
                        .format(&time::format_description::well_known::Rfc3339)
                        .map_err(|_| BrowserError::Protocol)?,
                    image: None,
                };
                let mut goal = None;
                if plan_id.is_some() && obs.pending_dialog.is_some() {
                    return Err(BrowserError::SensitiveControl);
                }
                if args["screenshot"] == true && obs.pending_dialog.is_some() {
                    record["imageUnavailable"] = json!("NATIVE_DIALOG_PENDING");
                }
                if args["screenshot"] == true && obs.pending_dialog.is_none() {
                    let pixels = target.screenshot(cancel).await?;
                    if pixels.epoch != obs.document_epoch {
                        return Err(BrowserError::StaleElementRef);
                    }
                    port.check().await.map_err(|_| BrowserError::OriginDenied)?;
                    use peer_store::browser_image::SensitivityClass;
                    let class = if pixels.sensitive_surface {
                        SensitivityClass::D3
                    } else {
                        SensitivityClass::D2
                    };
                    if plan_id.is_some() && class != SensitivityClass::D2 {
                        return Err(BrowserError::SensitiveControl);
                    }
                    if class == SensitivityClass::D3 {
                        receipt.observation.expires_at = now.unix_timestamp() + 120;
                    }
                    let capture = peer_store::browser_image::ImageCapture {
                        owner_bot_id: owner.bot.clone(),
                        conversation_id: owner.conversation.clone(),
                        tool_call_id: tool_call.clone(),
                        grant_id: authority.grant.clone(),
                        document_epoch: pixels.epoch,
                        logical_width: pixels.viewport.width as u32,
                        logical_height: pixels.viewport.height as u32,
                        dpr: pixels.viewport.dpr,
                        crop_scale_transform: [
                            pixels.output_scale[0],
                            0.,
                            0.,
                            pixels.output_scale[1],
                            0.,
                            0.,
                        ],
                        sensitivity_class: class,
                        expires_at: receipt.observation.expires_at,
                    };
                    let artifact = peer_store::ToolArtifactStore::new(&self.home)
                        .publish_browser_image(
                            capture,
                            &pixels.raw,
                            (class != SensitivityClass::D3).then_some(pixels.model.as_slice()),
                            &|| cancel.is_cancelled(),
                        )
                        .map_err(|_| BrowserError::ProfileUnavailable)?;
                    port.check().await.map_err(|_| BrowserError::OriginDenied)?;
                    policy
                        .bind_browser_image(&peer_store::vault_rules::browser::ImageGrantBinding {
                            artifact: artifact.clone(),
                            ..receipt.observation.clone()
                        })
                        .map_err(|_| BrowserError::OriginDenied)?;
                    record["browserImageArtifact"] = json!(artifact);
                    receipt.image = Some(artifact);
                    if let Some(plan_id) = plan_id {
                        use base64::{Engine, engine::general_purpose::STANDARD};
                        let gate = image_gate(&policy, &owner, &self.workspace)
                            .map_err(|_| BrowserError::OriginDenied)?;
                        let binding = gate
                            .resolve(&owner.bot, &owner.conversation, &tool_call)
                            .map_err(|_| BrowserError::OriginDenied)?;
                        let (info, masked) = artifacts
                            .read_browser_pixels(
                                &binding.artifact,
                                &peer_store::browser_image::ImageAccess {
                                    owner_bot_id: &owner.bot,
                                    conversation_id: &owner.conversation,
                                    tool_call_id: &tool_call,
                                    grant_active: &|id| id == binding.grant_id,
                                },
                                &|| cancel.is_cancelled(),
                            )
                            .map_err(|_| BrowserError::SensitiveControl)?;
                        if info.capture.sensitivity_class != SensitivityClass::D2
                            || info.capture.document_epoch != obs.document_epoch
                        {
                            return Err(BrowserError::SensitiveControl);
                        }
                        let png = peer_browser::screenshot::goal_preview_png(
                            &masked,
                            info.model_width,
                            info.model_height,
                        )?;
                        goal = Some(
                            json!({"planId":plan_id,"width":info.model_width,"height":info.model_height,
                            "artifactHash":format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&png)),
                            "image":STANDARD.encode(png),"sensitivity":"D2","contentFingerprint":peer_protocol::javascript_json_digest(&json!(obs.text)).map_err(|_|BrowserError::Protocol)?}),
                        );
                    }
                }
                port.check().await.map_err(|_| BrowserError::OriginDenied)?;
                policy
                    .bind_browser_observation(&receipt)
                    .map_err(|_| BrowserError::OriginDenied)?;
                if receipt.image.is_some() {
                    target.bind_screenshot(obs.snapshot_rev, &tool_call)?;
                }
                let reviewed = target
                    .finish_observation(
                        token.as_deref(),
                        &tool_call,
                        obs.document_epoch,
                        goal.as_ref(),
                        cancel,
                    )
                    .await?;
                if let Some(reference) = reviewed {
                    let generation = target
                        .guest_generation()
                        .ok_or(BrowserError::Disconnected)?;
                    let binding = peer_store::vault_rules::browser::GoalImageReceipt {
                        owner: owner.bot.clone(),
                        conversation: owner.conversation.clone(),
                        tool_call: tool_call.clone(),
                        grant: authority.grant,
                        profile: target.profile_id().to_owned(),
                        target_generation: generation.to_owned(),
                        document_epoch: obs.document_epoch,
                        plan_id: plan_id.ok_or(BrowserError::Protocol)?.to_owned(),
                        artifact_ref: reference.clone(),
                        artifact_hash: goal
                            .as_ref()
                            .and_then(|value| value["artifactHash"].as_str())
                            .ok_or(BrowserError::Protocol)?
                            .to_owned(),
                        desktop_connection: target
                            .desktop_connection()
                            .ok_or(BrowserError::Disconnected)?
                            .to_owned(),
                    };
                    let current = Arc::downgrade(&target);
                    image_gate(&policy, &owner, &self.workspace)?
                        .bind_goal_image(
                            &binding,
                            &artifacts,
                            Arc::new(move || {
                                let target = current.upgrade()?;
                                let generation = target.guest_generation()?.to_owned();
                                Some((generation, target.supervisor.document_epoch().ok()?))
                            }),
                        )
                        .map_err(|_| BrowserError::OriginDenied)?;
                    record["goalTargetGeneration"] = json!(generation);
                    record["goalArtifactRef"] = json!(reference);
                    record["goalPlanId"] = json!(plan_id);
                }
                Ok(record)
            }
            Scroll => {
                let axis = |key: &str| {
                    i32::try_from(args[key].as_i64().unwrap_or_default())
                        .map_err(|_| BrowserError::Protocol)
                };
                let (x, y) = (axis("x")?, axis("y")?);
                if args.get("ref").is_some() {
                    target
                        .act(reference()?, Action::Scroll { x, y }, false, cancel)
                        .await
                } else {
                    target.scroll_viewport(x, y, cancel).await
                }
            }
            Hover => target.act(reference()?, Action::Hover, false, cancel).await,
            Interact => {
                let value = |key: &str| args[key].as_str().ok_or(BrowserError::Protocol);
                let action = match value("action")? {
                    "canvas_click" => {
                        let (viewport, dpr) =
                            canvas_metrics.ok_or(BrowserError::StaleElementRef)?;
                        let coordinate = |field: &str| {
                            args[field]
                                .as_i64()
                                .and_then(|n| i32::try_from(n).ok())
                                .ok_or(BrowserError::Protocol)
                        };
                        Action::CanvasClick {
                            x: coordinate("x")?,
                            y: coordinate("y")?,
                            capture_call: value("captureCallId")?,
                            viewport,
                            dpr,
                        }
                    }
                    "click" => Action::Click,
                    "double_click" => Action::DoubleClick,
                    "type" => Action::Type(value("text")?),
                    "key" => Action::Key(value("key")?),
                    "drag" => Action::Drag {
                        destination: value("toRef")?,
                    },
                    "check" => {
                        Action::Check(args["checked"].as_bool().ok_or(BrowserError::Protocol)?)
                    }
                    "select" => Action::Select(value("option")?),
                    _ => return Err(BrowserError::UnsupportedCapability),
                };
                if matches!(action, Action::Click) {
                    target
                        .click_with_receipt(tool_call.clone(), reference()?, submit, cancel)
                        .await
                } else {
                    target.act(reference()?, action, submit, cancel).await
                }
            }
            Wait => {
                let condition = peer_browser::wait::Condition::parse(
                    args["condition"].as_str().unwrap_or("text_visible"),
                    args["text"].as_str(),
                    args["selector"].as_str(),
                )?;
                target
                    .wait_for(
                        condition,
                        args["frame"].as_str(),
                        generation,
                        Duration::from_millis(
                            args["timeoutMs"].as_u64().unwrap_or(5000).clamp(1, 30000),
                        ),
                        cancel,
                    )
                    .await?;
                Ok(json!({"matched":true}))
            }
            Dialog => {
                let accept = match args["action"].as_str() {
                    Some("accept") => true,
                    Some("dismiss") => false,
                    _ => return Err(BrowserError::Protocol),
                };
                target
                    .supervisor
                    .dialog(
                        args["dialogId"]
                            .as_str()
                            .ok_or(BrowserError::StaleElementRef)?,
                        accept,
                        args["promptText"].as_str(),
                        cancel,
                    )
                    .await?;
                Ok(json!({"accepted":accept}))
            }
            Transfer => {
                let policy = peer_store::PolicyStore::new(&self.home);
                let store = peer_store::ToolArtifactStore::new(&self.home);
                let epoch = target.supervisor.document_epoch()?;
                let mut result = match args["action"].as_str() {
                    Some("download") => {
                        target
                            .download(
                                args["url"].as_str().ok_or(BrowserError::TransferRequired)?,
                                cancel,
                            )
                            .await?
                    }
                    Some("publish_download") => {
                        let id = args["transferRef"]
                            .as_str()
                            .ok_or(BrowserError::TransferRequired)?;
                        let sha = args["sha256"]
                            .as_str()
                            .ok_or(BrowserError::TransferRequired)?;
                        let capture = args["captureCallId"]
                            .as_str()
                            .ok_or(BrowserError::TransferRequired)?;
                        port.check().await.map_err(|_| BrowserError::OriginDenied)?;
                        target
                            .publish_download(
                                id,
                                sha,
                                &store,
                                args["confirmExecutable"] == true,
                                |epoch| {
                                    let gate = image_gate(&policy, &owner, &self.workspace)
                                        .map_err(|_| BrowserError::OriginDenied)?;
                                    let prior = store
                                        .check_transfer_header(
                                            &gate,
                                            &owner.bot,
                                            &owner.conversation,
                                            capture,
                                        )
                                        .map_err(|_| BrowserError::OriginDenied)?;
                                    if prior.binding.origin != scope
                                        || prior.document_epoch != epoch
                                        || prior.transfer_ref.as_deref() != Some(id)
                                        || prior.source_sha256 != sha
                                        || prior.stream_id != authority.stream_id
                                    {
                                        return Err(BrowserError::OriginDenied);
                                    }
                                    Ok(gate)
                                },
                                cancel,
                            )
                            .await?
                    }
                    Some("upload") => {
                        target
                            .act(
                                reference()?,
                                Action::Upload(
                                    self.upload
                                        .as_ref()
                                        .ok_or(BrowserError::TransferRequired)?
                                        .authorized(&owner, &authority, &tool_call, &scope)
                                        .map_err(|_| BrowserError::TransferRequired)?,
                                ),
                                false,
                                cancel,
                            )
                            .await?
                    }
                    _ => return Err(BrowserError::UnsupportedCapability),
                };
                let captured = time::OffsetDateTime::now_utc();
                let header = store
                    .publish_browser_observation(&owner.conversation, &result.to_string(), &|| {
                        cancel.is_cancelled()
                    })
                    .map_err(|_| BrowserError::ProfileUnavailable)?;
                port.check().await.map_err(|_| BrowserError::Unknown)?;
                let receipt = peer_store::vault_rules::browser::TransferReceipt {
                    binding: peer_store::vault_rules::browser::ImageGrantBinding {
                        grant_id: authority.grant,
                        workspace_id: owner.bot,
                        conversation_id: owner.conversation,
                        tool_call_id: tool_call.clone(),
                        origin: scope,
                        related_origins: authority.related_origins,
                        policy_revision: generation,
                        rule: authority.rule,
                        artifact: header,
                        expires_at: captured.unix_timestamp() + 120,
                    },
                    stream_id: authority.stream_id,
                    document_epoch: epoch,
                    captured_at: captured
                        .format(&time::format_description::well_known::Rfc3339)
                        .map_err(|_| BrowserError::Unknown)?,
                    source_sha256: result["sha256"]
                        .as_str()
                        .ok_or(BrowserError::Unknown)?
                        .into(),
                    bytes: result["bytes"].as_u64().ok_or(BrowserError::Unknown)?,
                    actual_mime: result["actualMime"]
                        .as_str()
                        .ok_or(BrowserError::Unknown)?
                        .into(),
                    transfer_ref: result["transferRef"].as_str().map(str::to_owned),
                    published: result
                        .get("artifactRef")
                        .map(|r| serde_json::from_value(r.clone()))
                        .transpose()
                        .map_err(|_| BrowserError::Unknown)?,
                };
                policy
                    .bind_browser_transfer(&receipt)
                    .map_err(|_| BrowserError::Unknown)?;
                result["captureCallId"] = json!(tool_call);
                Ok(result)
            }
            Session => Err(BrowserError::UnsupportedCapability),
        };
        if matches!(result, Err(BrowserError::StaleElementRef))
            && port.check().await.is_ok()
            && let Ok(fresh) = target
                .observe_focused(
                    generation,
                    peer_browser::observation::ObservationFocus {
                        limit: Some(12),
                        ..Default::default()
                    },
                    cancel,
                )
                .await
            && port.check().await.is_ok()
        {
            // The original action is never retried. Re-observe only the currently
            // admitted frames while the exact call's authority is still live.
            return Ok(BrowserCompletion::StaleObservation(json!({
                "source":fresh.source,"untrusted":true,"text":fresh.text,
                "snapshotRev":fresh.snapshot_rev,"documentEpoch":fresh.document_epoch,
                "truncated":fresh.truncated
            })));
        }
        result.map(BrowserCompletion::Output)
    }
}

#[cfg(test)]
mod tests {
    use super::argument_record;
    use serde_json::json;

    #[test]
    fn browser_records_include_only_safe_fields_from_projected_capabilities() {
        let cases = [
            (
                "local.browser.navigate",
                json!({"url":"https://user:pass@example.test:8443/private?code=secret#fragment","headers":{"Authorization":"Bearer token"}}),
                json!({"origin":"https://example.test:8443"}),
            ),
            (
                "local.browser.dialog",
                json!({"action":"accept","promptText":"private input","defaultPrompt":"private default"}),
                json!({"action":"accept"}),
            ),
            (
                "local.browser.interact",
                json!({"action":"type","ref":"@e12","text":"private input","Cookie":"private cookie"}),
                json!({"action":"type","ref":"@e12"}),
            ),
        ];
        for (id, raw, expected) in cases {
            assert_eq!(argument_record(id, &raw), Some(expected));
            assert_eq!(argument_record("local.web.control.navigate", &raw), None);
            assert_eq!(argument_record("browser_navigate", &raw), None);
        }
    }
}

#[cfg(test)]
mod classic_tests {
    use super::*;

    #[test]
    fn goal_plan_requires_an_explicit_screenshot_and_existing_legacy_target() {
        let root = tempfile::tempdir().unwrap();
        let mut registry = super::super::ProviderRegistry::default();
        registry.register(Box::new(BrowserProvider::classic_for("original-chat")));
        let projection = registry.project().unwrap();
        assert_eq!(
            projection.capability("browser_screenshot"),
            Some("local.browser.observe")
        );
        let original = json!({"origin":"https://example.test","profileId":"p","planId":"plan","screenshot":false});
        assert_eq!(
            registry
                .prepare(
                    &projection,
                    "browser_observe",
                    original,
                    root.path(),
                    root.path()
                )
                .err()
                .unwrap()
                .0,
            "tool_arguments_invalid"
        );
        assert_eq!(
            registry
                .prepare(
                    &projection,
                    "browser_screenshot",
                    json!({"planId":"plan"}),
                    root.path(),
                    root.path()
                )
                .err()
                .unwrap()
                .0,
            "legacy_browser_target_unavailable"
        );
    }

    #[test]
    fn classic_upload_is_declined_before_file_lookup() {
        let directory = tempfile::tempdir().unwrap();
        let args = json!({"action":"upload", "path":"absent", "origin":"https://example.test", "profileId":"p"});
        let error = BrowserProvider::classic()
            .prepare(
                "local.browser.transfer",
                args,
                directory.path(),
                directory.path(),
            )
            .err()
            .unwrap();
        assert_eq!(error.0, "CLASSIC_UPLOAD_UNAVAILABLE");
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }
}
