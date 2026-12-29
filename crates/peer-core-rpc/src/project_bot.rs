//! Project Agent Bot RPC domain handlers:
//! - `project.profile.{readAvatar, update}`
//! - `project.access.{read, update}`
//! - `project.bot.{markRead, listApprovals, listHistory, search}`

use crate::{protocol::RpcError, server::ServerContext};
use peer_project_agent::{
    AvatarPartsPatch, BOT_AVATAR_COLORS, BOT_AVATAR_HEADS, BOT_AVATAR_NECKS, BOT_AVATAR_SHAPES,
    BotDirectory, BotProfileStore, ProjectRegistry, bot_search::GoalPlanIndex, clean_display_name,
    is_valid_workspace_id, now_iso,
};
use peer_protocol::LocalAccessLevel;
use peer_store::{
    ApprovalStore, ConversationListQuery, ConversationStore, PolicyStore, PolicyUpdateError,
    StoreError,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
};

const AVATAR_MAX_BYTES: u64 = 1024 * 1024;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const BOT_PROACTIVITY_LEVELS: [&str; 6] = ["inherit", "quiet", "low", "standard", "high", "muted"];
const MODEL_POLICY_ROLES: [&str; 8] = [
    "project_agent",
    "session_worker",
    "explorer",
    "verifier",
    "visual_verifier",
    "memory_curator",
    "objective_probe",
    "compactor",
];
const MODEL_POLICY_TIERS: [&str; 4] = ["strong", "fast", "economy", "vision"];
fn accepts_reasoning_effort(effort: &str) -> bool {
    (1..=64).contains(&effort.len())
        && effort
            .as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && effort
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}
const ACTIVE_PLAN_STATUSES: [&str; 8] = [
    "drafting",
    "awaiting_approval",
    "approved",
    "accepted",
    "executing",
    "paused",
    "interrupted",
    "failed",
];
const TERMINAL_GOAL_STATUSES: [&str; 3] = ["completed", "failed", "cancelled"];

fn ok_fail(code: &str) -> Value {
    json!({ "ok": false, "code": code })
}

pub(crate) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    if input.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn retry_transient_windows_image_io<T>(
    mut op: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let mut attempt = 0usize;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(error)
                if cfg!(windows)
                    && attempt < 20
                    && matches!(error.raw_os_error(), Some(5 | 32 | 33 | 303)) =>
            {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
    }
}

fn is_valid_image_source(path: &Path) -> bool {
    let Ok(meta) = retry_transient_windows_image_io(|| fs::metadata(path)) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > AVATAR_MAX_BYTES {
        return false;
    }
    let Ok(bytes) = retry_transient_windows_image_io(|| fs::read(path)) else {
        return false;
    };
    (bytes.len() >= 8 && bytes[..4] == [0x89, 0x50, 0x4e, 0x47])
        || (bytes.len() >= 3 && bytes[..3] == [0xff, 0xd8, 0xff])
        || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

fn validate_model_policy_shape(policy: &Value) -> Result<(), &'static str> {
    if policy.is_null() {
        return Ok(());
    }
    let Some(obj) = policy.as_object() else {
        return Err("INVALID_MODEL_POLICY");
    };
    if obj.keys().any(|k| k != "scope" && k != "overrides") {
        return Err("INVALID_MODEL_POLICY");
    }
    if let Some(scope_val) = obj.get("scope").filter(|v| !v.is_null()) {
        let Some(scope) = scope_val.as_object() else {
            return Err("INVALID_MODEL_POLICY");
        };
        if scope
            .keys()
            .any(|k| !matches!(k.as_str(), "modelProviderIds" | "families" | "localOnly"))
        {
            return Err("INVALID_MODEL_POLICY");
        }
        if let Some(ids) = scope.get("modelProviderIds") {
            let Some(arr) = ids.as_array() else {
                return Err("INVALID_MODEL_POLICY");
            };
            if arr.len() > 100 || arr.iter().any(|v| v.as_str().is_none()) {
                return Err("INVALID_MODEL_POLICY");
            }
        }
        if let Some(families) = scope.get("families") {
            let Some(arr) = families.as_array() else {
                return Err("INVALID_MODEL_POLICY");
            };
            if arr.len() > 100
                || arr.iter().any(|v| {
                    v.as_str()
                        .is_none_or(|s| s.trim().is_empty() || s.chars().count() > 100)
                })
            {
                return Err("INVALID_MODEL_POLICY");
            }
        }
        if let Some(local_only) = scope.get("localOnly")
            && !local_only.is_boolean()
        {
            return Err("INVALID_MODEL_POLICY");
        }
    }
    if let Some(overrides_val) = obj.get("overrides").filter(|v| !v.is_null()) {
        let Some(overrides) = overrides_val.as_object() else {
            return Err("INVALID_MODEL_POLICY");
        };
        for (role, setting_val) in overrides {
            if !MODEL_POLICY_ROLES.contains(&role.as_str()) {
                return Err("INVALID_MODEL_POLICY");
            }
            let Some(setting) = setting_val.as_object() else {
                return Err("INVALID_MODEL_POLICY");
            };
            let mode = setting.get("mode").and_then(Value::as_str);
            let valid_mode = match mode {
                Some("tier") => setting
                    .get("tier")
                    .and_then(Value::as_str)
                    .is_some_and(|t| MODEL_POLICY_TIERS.contains(&t)),
                Some("fixed") => setting
                    .get("modelProviderId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()),
                Some("auto") => setting
                    .get("pool")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        !arr.is_empty()
                            && arr.len() <= 100
                            && arr.iter().all(|v| v.as_str().is_some())
                    }),
                _ => false,
            };
            if let Some(effort_val) = setting.get("reasoningEffort").filter(|v| !v.is_null()) {
                let Some(effort) = effort_val.as_str() else {
                    return Err("INVALID_REASONING_EFFORT");
                };
                if !accepts_reasoning_effort(effort) {
                    return Err("INVALID_REASONING_EFFORT");
                }
            }
            if let Some(fast_mode) = setting.get("fastMode")
                && !fast_mode.is_boolean()
            {
                return Err("INVALID_FAST_MODE");
            }
            if !valid_mode {
                return Err("INVALID_MODEL_POLICY");
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// project.profile.{readAvatar, update}
// ---------------------------------------------------------------------------

pub fn handle_profile_read_avatar(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let ws = params_val
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    match BotProfileStore::new(&ctx.config.data_home).read_avatar(ws) {
        Ok((mime, bytes)) => Ok(json!({
            "ok": true,
            "dataUrl": format!("data:{mime};base64,{}", encode_base64(&bytes)),
        })),
        Err(err) => Ok(ok_fail(err.code)),
    }
}

pub fn handle_profile_update(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let Some(obj) = params_val.as_object() else {
        return Ok(ok_fail("NOT_FOUND"));
    };
    let ws = obj.get("workspaceId").and_then(Value::as_str).unwrap_or("");
    let store = BotProfileStore::new(&ctx.config.data_home);
    let existing = match store.read_strict(ws) {
        Ok(Some(profile)) => profile,
        Ok(None) => return Ok(ok_fail("NOT_FOUND")),
        Err(error) => return Ok(ok_fail(error.code)),
    };
    let binding = match obj.get("runtimeBinding") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => {
            let Ok(binding) = serde_json::from_value(value.clone()) else {
                return Ok(ok_fail("invalid_runtime_binding"));
            };
            if let Err(code) = peer_runtime::harness::RuntimeCatalog::validate_binding(&binding) {
                return Ok(ok_fail(code));
            }
            Some(Some(binding))
        }
    };
    if existing.status == "archived" {
        return Ok(ok_fail("NOT_FOUND"));
    }

    let mut _guard = None;
    if let Some(Some(b)) = &binding {
        _guard = match crate::project_bot_live::binding_guard(ctx, &params_val, b) {
            Ok(guard) => guard,
            Err(code) => return Ok(ok_fail(code)),
        };
    }
    if obj
        .get("modelPolicy")
        .is_some_and(|v| !v.is_null() && Some(v) != existing.model_policy.as_ref())
        && _guard.is_none()
    {
        _guard = match peer_store::ModelConfigStore::new(&ctx.config.data_home)
            .begin(std::time::Duration::ZERO, None)
        {
            Ok(guard) => Some(guard),
            Err(_) => return Ok(ok_fail("MODEL_CONFIG_UNAVAILABLE")),
        };
    }
    // Pre-validate all policy & profile fields before writing any mutation.
    let auto_handoff = match obj.get("autoHandoffOnPolicyAccept") {
        None => None,
        Some(v) => match v.as_bool() {
            Some(b) => Some(b),
            None => return Ok(ok_fail("INVALID_HANDOFF_POLICY")),
        },
    };
    let plan_approval = match obj.get("planApproval") {
        None => None,
        Some(v) => match v.as_str() {
            Some(s @ ("never" | "writes" | "always")) => Some(s),
            _ => return Ok(ok_fail("INVALID_PLAN_APPROVAL")),
        },
    };
    let acceptance_policy = match obj.get("acceptancePolicy") {
        None => None,
        Some(v) => match v.as_str() {
            Some(s @ ("auto" | "confirm")) => Some(s),
            _ => return Ok(ok_fail("INVALID_ACCEPTANCE_POLICY")),
        },
    };
    let model_policy = match obj.get("modelPolicy") {
        None => None,
        Some(v) => {
            if let Err(code) = validate_model_policy_shape(v) {
                return Ok(ok_fail(code));
            }
            if let Err(code) =
                crate::model_routing_rpc::validate_profile_model_policy_against_providers(
                    &ctx.config.data_home,
                    v,
                    existing.model_policy.as_ref(),
                )
            {
                return Ok(ok_fail(code));
            }
            Some(v.clone())
        }
    };
    let capability_policy = match obj.get("capabilityPolicy") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => match validate_capability_policy_shape(v) {
            Ok(normalized) => Some(normalized),
            Err(code) => return Ok(ok_fail(code)),
        },
    };
    let display_name = match obj.get("displayName").and_then(Value::as_str) {
        None => None,
        Some(raw) => {
            let cleaned = clean_display_name(raw);
            if cleaned.is_empty() {
                return Ok(ok_fail("INVALID_NAME"));
            }
            Some(cleaned)
        }
    };
    let regenerate_avatar = obj.get("regenerateAvatar").and_then(Value::as_bool) == Some(true);
    let avatar_color = match obj.get("avatarColor") {
        None => None,
        Some(v) => match v.as_str() {
            Some(c) if BOT_AVATAR_COLORS.contains(&c) => Some(c),
            _ => return Ok(ok_fail("INVALID_AVATAR_COLOR")),
        },
    };
    let avatar_parts = match obj.get("avatarParts") {
        None => None,
        Some(v) => {
            let Some(parts_obj) = v.as_object() else {
                return Ok(ok_fail("INVALID_AVATAR_PARTS"));
            };
            if parts_obj
                .keys()
                .any(|k| !matches!(k.as_str(), "shape" | "color" | "head" | "neck" | "backdrop"))
            {
                return Ok(ok_fail("INVALID_AVATAR_PARTS"));
            }
            let shape = match parts_obj.get("shape") {
                None => None,
                Some(s) => match s.as_str() {
                    Some(v) if BOT_AVATAR_SHAPES.contains(&v) => Some(v),
                    _ => return Ok(ok_fail("INVALID_AVATAR_PARTS")),
                },
            };
            let color = match parts_obj.get("color") {
                None => None,
                Some(c) => match c.as_str() {
                    Some(v) if BOT_AVATAR_COLORS.contains(&v) => Some(v),
                    _ => return Ok(ok_fail("INVALID_AVATAR_COLOR")),
                },
            };
            let head = match parts_obj.get("head") {
                None => None,
                Some(h) => match h.as_str() {
                    Some(v) if BOT_AVATAR_HEADS.contains(&v) => Some(v),
                    _ => return Ok(ok_fail("INVALID_AVATAR_PARTS")),
                },
            };
            let neck = match parts_obj.get("neck") {
                None => None,
                Some(n) => match n.as_str() {
                    Some(v) if BOT_AVATAR_NECKS.contains(&v) => Some(v),
                    _ => return Ok(ok_fail("INVALID_AVATAR_PARTS")),
                },
            };
            let backdrop = match parts_obj.get("backdrop") {
                None => None,
                Some(b) => match b.as_bool() {
                    Some(v) => Some(v),
                    None => return Ok(ok_fail("INVALID_AVATAR_PARTS")),
                },
            };
            Some(AvatarPartsPatch {
                shape,
                color,
                head,
                neck,
                backdrop,
            })
        }
    };
    let proactivity = match obj.get("proactivity").and_then(Value::as_str) {
        None => None,
        Some(level) => {
            if !BOT_PROACTIVITY_LEVELS.contains(&level) {
                return Ok(ok_fail("INVALID_PROACTIVITY"));
            }
            Some(level)
        }
    };
    let communication_style = match obj.get("communicationStyle") {
        None => None,
        Some(v) => match v.as_str() {
            Some(style)
                if peer_project_agent::BOT_PROFILE_COMMUNICATION_STYLES.contains(&style) =>
            {
                Some(style)
            }
            _ => return Ok(ok_fail("INVALID_COMMUNICATION_STYLE")),
        },
    };
    let avatar_source_path = match obj.get("avatarSourcePath") {
        None => None,
        Some(v) => {
            let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                return Ok(ok_fail("INVALID_IMAGE"));
            };
            if !is_valid_image_source(Path::new(s)) {
                return Ok(ok_fail("INVALID_IMAGE"));
            }
            Some(s)
        }
    };

    // A rejected binding must fail inside set_runtime_binding before any other
    // profile field is written. External engines are already freeze+admit gated
    // in the server; this covers Peer bindings whose instance id cannot freeze.
    if let Some(patch) = binding
        && let Err(error) = store.set_runtime_binding(ws, patch)
    {
        return Ok(ok_fail(error.code));
    }

    if let Some(name) = display_name {
        let mut cur = store.read(ws).ok_or_else(|| {
            RpcError::internal_error("profile vanished during displayName update")
        })?;
        cur.display_name = name;
        if let Err(err) = store.save(cur) {
            return Ok(ok_fail(err.code));
        }
    }
    if regenerate_avatar && let Err(err) = store.regenerate_avatar(ws) {
        return Ok(ok_fail(err.code));
    }
    if let Some(color) = avatar_color
        && let Err(err) = store.set_avatar_color(ws, color)
    {
        return Ok(ok_fail(err.code));
    }
    if let Some(parts) = avatar_parts
        && let Err(err) = store.set_avatar_parts(ws, parts)
    {
        return Ok(ok_fail(err.code));
    }
    if let Some(level) = proactivity {
        let Some(mut cur) = store.read(ws) else {
            return Ok(ok_fail("NOT_FOUND"));
        };
        cur.proactivity = Some(level.to_owned());
        if let Err(err) = store.save(cur) {
            return Ok(ok_fail(err.code));
        }
    }
    if let Some(style) = communication_style {
        let Some(mut cur) = store.read(ws) else {
            return Ok(ok_fail("NOT_FOUND"));
        };
        cur.communication_style = Some(style.to_owned());
        if let Err(err) = store.save(cur) {
            return Ok(ok_fail(err.code));
        }
    }
    if let Some(src) = avatar_source_path
        && let Err(err) = store.install_avatar(ws, Path::new(src))
    {
        return Ok(ok_fail(err.code));
    }
    let model_changed = model_policy.as_ref().is_some_and(|policy| {
        let previous = existing.model_policy.as_ref().unwrap_or(&Value::Null);
        previous["scope"] != policy["scope"]
            || previous["overrides"]["project_agent"] != policy["overrides"]["project_agent"]
    });
    if auto_handoff.is_some()
        || plan_approval.is_some()
        || acceptance_policy.is_some()
        || model_policy.is_some()
        || capability_policy.is_some()
    {
        let Some(mut cur) = store.read(ws) else {
            return Ok(ok_fail("NOT_FOUND"));
        };
        if let Some(handoff) = auto_handoff {
            cur.auto_handoff_on_policy_accept = handoff;
        }
        if let Some(pa) = plan_approval {
            cur.plan_approval = Some(pa.to_owned());
        }
        if let Some(ap) = acceptance_policy {
            cur.acceptance_policy = Some(ap.to_owned());
        }
        if let Some(mp) = model_policy {
            cur.model_policy = Some(mp);
        }
        if let Some(cp) = capability_policy {
            cur.capability_policy = cp;
        }
        if let Err(err) = store.save(cur) {
            return Ok(ok_fail(err.code));
        }
    }
    drop(_guard);

    if model_changed {
        let host = ctx.project_host.host();
        host.clear_workspace_failure_holds(ws);
        host.runner().reset_circuit_breaker_for(ws);
        ctx.project_host.resume_workspace(ws);
    }
    match store.read(ws) {
        Some(profile) => {
            ctx.project_host
                .emit_memory_policy_changed(vec![ws.to_owned()]);
            Ok(json!({ "ok": true, "profile": profile }))
        }
        None => Ok(ok_fail("NOT_FOUND")),
    }
}

fn validate_capability_policy_shape(
    value: &Value,
) -> Result<Option<peer_project_agent::BotCapabilityPolicy>, &'static str> {
    let Some(obj) = value.as_object() else {
        return Err("INVALID_CAPABILITY_POLICY");
    };
    const ALLOWED_KEYS: [&str; 4] = [
        "enabledSkillIds",
        "disabledSkillIds",
        "enabledMcpIds",
        "disabledMcpIds",
    ];
    if obj.keys().any(|k| !ALLOWED_KEYS.contains(&k.as_str())) {
        return Err("INVALID_CAPABILITY_POLICY");
    }
    let parse_list = |key: &str| -> Result<Vec<String>, &'static str> {
        let Some(raw) = obj.get(key) else {
            return Ok(Vec::new());
        };
        let Some(arr) = raw.as_array() else {
            return Err("INVALID_CAPABILITY_POLICY");
        };
        if arr.len() > 256 {
            return Err("INVALID_CAPABILITY_POLICY");
        }
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let Some(s) = item.as_str() else {
                return Err("INVALID_CAPABILITY_POLICY");
            };
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed.len() > 200 || trimmed.chars().any(|c| c.is_control())
            {
                return Err("INVALID_CAPABILITY_POLICY");
            }
            out.push(trimmed.to_owned());
        }
        Ok(out)
    };
    let policy = peer_project_agent::BotCapabilityPolicy {
        enabled_skill_ids: parse_list("enabledSkillIds")?,
        disabled_skill_ids: parse_list("disabledSkillIds")?,
        enabled_mcp_ids: parse_list("enabledMcpIds")?,
        disabled_mcp_ids: parse_list("disabledMcpIds")?,
    };
    Ok(policy.normalize())
}

// ---------------------------------------------------------------------------
// project.access.{read, update}
// ---------------------------------------------------------------------------

fn js_truthy(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

fn ensure_policy_db_exists(data_home: &Path) -> Result<(), &'static str> {
    let sqlite_path = data_home.join("project-runtime").join("bot-access.sqlite");
    if sqlite_path.exists() {
        return Ok(());
    }
    PolicyStore::new(data_home)
        .initialize(LocalAccessLevel::AskBeforeLocal, &now_iso(), None)
        .map(|_| ())
        .map_err(|_| "POLICY_UNAVAILABLE")
}

/// Only the creation command may register a newly bound folder bot.
/// A bare host without an initialized authority stays unprivileged. In
/// particular, never initialize a missing database from the bot roster.
pub(crate) fn register_new_folder_bot(
    home: &Path,
    workspace: &str,
    conversation: &str,
) -> Result<(), &'static str> {
    if conversation.trim().is_empty() || !is_valid_workspace_id(workspace) {
        return Err("OUT_OF_SCOPE");
    }
    let present = home
        .join("project-runtime/bot-access.sqlite")
        .try_exists()
        .map_err(|_| "POLICY_UNAVAILABLE")?;
    if !present {
        return Ok(());
    }
    let policy = PolicyStore::new(home)
        .read_or_register(workspace, &now_iso())
        .map_err(|_| "POLICY_UNAVAILABLE")?;
    if policy.conversation_id != conversation {
        return Err("OUT_OF_SCOPE");
    }
    Ok(())
}

pub(crate) fn read_workspace_access_policy(data_home: &Path, workspace_id: &str) -> Value {
    if !is_valid_workspace_id(workspace_id) {
        return ok_fail("NOT_FOUND");
    }
    let Some(profile) = BotProfileStore::new(data_home)
        .read(workspace_id)
        .filter(|p| p.is_active())
        .filter(|p| {
            p.agent_conversation_id
                .as_deref()
                .is_some_and(|s| !s.is_empty())
        })
    else {
        return ok_fail("NOT_FOUND");
    };
    // Initialization and first registration are commands. In particular a
    // control/preview recheck must never resurrect an absent policy.
    match PolicyStore::new(data_home).read_existing(workspace_id) {
        Ok(policy) if Some(&policy.conversation_id) != profile.agent_conversation_id.as_ref() => {
            ok_fail("OUT_OF_SCOPE")
        }
        Ok(policy) => json!({
            "ok": true,
            "policy": policy,
            "inherited": false,
            "botName": profile.display_name,
        }),
        Err(StoreError::NotFound) => ok_fail("NOT_FOUND"),
        Err(StoreError::OutOfScope) => ok_fail("OUT_OF_SCOPE"),
        Err(_) => ok_fail("POLICY_UNAVAILABLE"),
    }
}

pub fn handle_access_read(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let Some(obj) = params_val.as_object() else {
        return Ok(ok_fail("INVALID_INPUT"));
    };
    if obj
        .keys()
        .any(|k| k != "workspaceId" && k != "conversationId")
    {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    let has_ws = js_truthy(obj.get("workspaceId"));
    let has_conv = js_truthy(obj.get("conversationId"));
    if has_ws == has_conv {
        return Ok(ok_fail("INVALID_INPUT"));
    }

    if has_ws {
        let Some(ws) = obj.get("workspaceId").and_then(Value::as_str) else {
            return Ok(ok_fail("NOT_FOUND"));
        };
        return Ok(read_workspace_access_policy(&ctx.config.data_home, ws));
    }

    let Some(conv_id) = obj.get("conversationId").and_then(Value::as_str) else {
        return Ok(ok_fail("INVALID_INPUT"));
    };

    let data_home = &ctx.config.data_home;
    let conv_store = ConversationStore::new(data_home);
    let conv_rows = match conv_store.list_conversations_view(&ConversationListQuery {
        roles: Some(vec![
            "default".into(),
            "project_agent".into(),
            "work_session".into(),
        ]),
        include_message_count: false,
        ..Default::default()
    }) {
        Ok(Value::Array(items)) => items,
        _ => return Ok(ok_fail("POLICY_UNAVAILABLE")),
    };
    let mut by_id: HashMap<String, Value> = HashMap::new();
    for row in conv_rows {
        if let Some(id) = row["id"].as_str().filter(|s| !s.is_empty()) {
            by_id.insert(id.to_owned(), row);
        }
    }
    let meta = by_id.get(conv_id);
    let plans = match GoalPlanIndex::read(data_home) {
        Ok(plans) => plans,
        Err(_) => return Ok(ok_fail("POLICY_UNAVAILABLE")),
    };
    let plan = match plans.latest_active(conv_id, &ACTIVE_PLAN_STATUSES) {
        Ok(plan) => plan,
        Err(_) => return Ok(ok_fail("POLICY_UNAVAILABLE")),
    };
    let plan = plan.as_ref();
    let ws_opt = plan
        .and_then(|p| p["delegationOrigin"]["workspaceId"].as_str())
        .or_else(|| meta.and_then(|m| m["workspaceId"].as_str()))
        .filter(|s| !s.is_empty());

    let profile = ws_opt.and_then(|ws| {
        if !is_valid_workspace_id(ws) {
            return None;
        }
        BotProfileStore::new(data_home)
            .read(ws)
            .filter(|p| p.is_active())
            .filter(|p| {
                p.agent_conversation_id
                    .as_deref()
                    .is_some_and(|s| !s.is_empty())
            })
    });

    let delegated = plan.is_some_and(|p| p["delegationOrigin"].is_object())
        || meta.is_some_and(|m| m["role"].as_str() == Some("work_session"));
    let root = profile
        .as_ref()
        .is_some_and(|p| p.agent_conversation_id.as_deref() == Some(conv_id));
    if !root && !delegated && meta.and_then(|m| m["role"].as_str()) != Some("project_agent") {
        return Ok(json!({ "ok": true, "policy": Value::Null, "inherited": false }));
    }

    let (Some(ws), Some(prof)) = (ws_opt, profile.as_ref()) else {
        return Ok(ok_fail("OUT_OF_SCOPE"));
    };
    if root
        || meta.is_some_and(|meta| {
            prof.agent_conversation_id
                .as_deref()
                .is_some_and(|root| peer_store::is_project_direct_conversation(meta, ws, root))
        })
    {
        return Ok(read_workspace_access_policy(data_home, ws));
    }

    let Some(bot_conv_id) = prof.agent_conversation_id.as_deref() else {
        return Ok(ok_fail("OUT_OF_SCOPE"));
    };
    let mut cursor: Option<String> = Some(conv_id.to_owned());
    let mut seen = HashSet::new();
    for _ in 0..4 {
        let Some(cur) = cursor.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(ok_fail("OUT_OF_SCOPE"));
        };
        if cur == bot_conv_id {
            break;
        }
        if !seen.insert(cur.to_owned()) {
            return Ok(ok_fail("OUT_OF_SCOPE"));
        }
        let row = by_id.get(cur);
        if let Some(r) = row
            && (r["workspaceId"].as_str() != Some(ws) || r["role"].as_str() != Some("work_session"))
        {
            return Ok(ok_fail("OUT_OF_SCOPE"));
        }
        let mut next_parent = row
            .and_then(|r| r["parentConversationId"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if next_parent.is_none() {
            let ancestor;
            let current = if cur == conv_id {
                plan
            } else {
                ancestor = match plans.latest_active(cur, &ACTIVE_PLAN_STATUSES) {
                    Ok(plan) => plan,
                    Err(_) => return Ok(ok_fail("POLICY_UNAVAILABLE")),
                };
                ancestor.as_ref()
            };
            next_parent = current
                .and_then(|p| p["delegationOrigin"]["parentConversationId"].as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        cursor = next_parent;
    }
    if cursor.as_deref() != Some(bot_conv_id) {
        return Ok(ok_fail("OUT_OF_SCOPE"));
    }
    let mut res = read_workspace_access_policy(data_home, ws);
    if res["ok"].as_bool() == Some(true) {
        res["inherited"] = json!(true);
    }
    Ok(res)
}

pub fn handle_access_update(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let Some(obj) = params_val.as_object() else {
        return Ok(ok_fail("INVALID_INPUT"));
    };
    if obj.keys().any(|k| {
        !matches!(
            k.as_str(),
            "workspaceId" | "expectedRevision" | "accessLevel"
        )
    }) {
        return Ok(ok_fail("INVALID_INPUT"));
    }
    let Some(ws) = obj
        .get("workspaceId")
        .and_then(Value::as_str)
        .filter(|s| is_valid_workspace_id(s))
    else {
        return Ok(ok_fail("INVALID_INPUT"));
    };
    let Some(expected_rev_i64) = obj
        .get("expectedRevision")
        .and_then(Value::as_i64)
        .filter(|&n| (1..=MAX_SAFE_INTEGER).contains(&n))
    else {
        return Ok(ok_fail("INVALID_INPUT"));
    };
    let expected_revision = expected_rev_i64 as u64;
    let level = match obj.get("accessLevel").and_then(Value::as_str) {
        Some("ask_before_local") => LocalAccessLevel::AskBeforeLocal,
        Some("session_local") => LocalAccessLevel::SessionLocal,
        Some("restricted_local") => LocalAccessLevel::RestrictedLocal,
        Some("full_local") => LocalAccessLevel::FullLocal,
        _ => return Ok(ok_fail("INVALID_INPUT")),
    };

    let data_home = &ctx.config.data_home;
    let Some(profile) = BotProfileStore::new(data_home)
        .read(ws)
        .filter(|p| p.is_active())
        .filter(|p| {
            p.agent_conversation_id
                .as_deref()
                .is_some_and(|s| !s.is_empty())
        })
    else {
        return Ok(ok_fail("NOT_FOUND"));
    };
    if let Err(code) = ensure_policy_db_exists(data_home) {
        return Ok(ok_fail(code));
    }
    let store = PolicyStore::new(data_home);
    let ts = now_iso();
    if let Err(err) = store.read_or_register(ws, &ts) {
        return Ok(ok_fail(match err {
            StoreError::NotFound => "NOT_FOUND",
            StoreError::OutOfScope => "OUT_OF_SCOPE",
            _ => "POLICY_UNAVAILABLE",
        }));
    }
    match store.update_existing(ws, expected_revision, level, &ts) {
        Ok(policy) => {
            ctx.project_host.emit_changed(vec![ws.to_owned()]);
            Ok(json!({
                "ok": true,
                "policy": policy,
                "inherited": false,
                "botName": profile.display_name,
            }))
        }
        Err(PolicyUpdateError::Conflict(before)) => Ok(json!({
            "ok": false,
            "code": "POLICY_CONFLICT",
            "policy": before,
        })),
        Err(PolicyUpdateError::Store(StoreError::InvalidInput)) => Ok(ok_fail("INVALID_INPUT")),
        Err(PolicyUpdateError::Store(StoreError::NotFound)) => Ok(ok_fail("NOT_FOUND")),
        Err(PolicyUpdateError::Store(StoreError::OutOfScope)) => Ok(ok_fail("OUT_OF_SCOPE")),
        Err(_) => Ok(ok_fail("POLICY_UNAVAILABLE")),
    }
}

// ---------------------------------------------------------------------------
// project.bot.{markRead, listApprovals, listHistory, search}
// ---------------------------------------------------------------------------

pub fn handle_bot_mark_read(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let ws = params_val
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !is_valid_workspace_id(ws) {
        return Ok(ok_fail("NOT_FOUND"));
    }
    match BotDirectory::new(&ctx.config.data_home).mark_read_bot(ws) {
        Ok(res) => Ok(json!({
            "ok": true,
            "at": res.at,
            "messageId": res.message_id,
            "changed": res.changed,
        })),
        Err(err) => Ok(ok_fail(err.code)),
    }
}

pub fn handle_bot_list_approvals(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    if params_val["directTurn"] == true {
        return Ok(list_direct_turn_approval_cards(ctx, &params_val));
    }
    let filter_obj = params_val.as_object();
    let runtime_root = ctx.config.data_home.join("project-runtime");
    let mut folded: Vec<(String, Value)> = Vec::new();
    let mut pos: HashMap<String, usize> = HashMap::new();

    let field = |key: &str| params_val[key].as_str().filter(|v| !v.is_empty());
    let matches = |row: &Value| {
        !ApprovalStore::is_project_turn(row)
            && ["state", "streamId", "conversationId"]
                .iter()
                .all(|key| field(key).is_none_or(|value| row[*key].as_str() == Some(value)))
            && filter_obj
                .and_then(|f| f.get("workspaceId"))
                .is_none_or(|ws| row["workspaceId"] == *ws)
    };
    if let Some(ws_val) = filter_obj.and_then(|o| o.get("workspaceId")) {
        if ws_val.is_null() {
            let file = runtime_root.join("_unscoped").join("approvals.jsonl");
            if file.is_file() {
                ApprovalStore::fold_legacy_file(&file, &mut folded, &mut pos, matches);
            }
        } else if let Some(ws_id) = ws_val.as_str().filter(|s| is_valid_workspace_id(s)) {
            let file = runtime_root.join(ws_id).join("approvals.jsonl");
            if file.is_file() {
                ApprovalStore::fold_legacy_file(&file, &mut folded, &mut pos, matches);
            }
        } else {
            return Ok(json!({ "ok": true, "approvals": [] }));
        }
    } else if let Ok(entries) = fs::read_dir(&runtime_root) {
        let mut subdirs: Vec<_> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|ft| ft.is_dir()))
            .collect();
        subdirs.sort_by_key(|e| e.file_name());
        for entry in subdirs {
            let file = entry.path().join("approvals.jsonl");
            if file.is_file() {
                ApprovalStore::fold_legacy_file(&file, &mut folded, &mut pos, matches);
            }
        }
    }

    let approvals = folded
        .into_iter()
        .map(|(_, row)| row)
        .filter(|row| !row.is_null())
        .collect::<Vec<_>>();
    Ok(json!({ "ok": true, "approvals": approvals }))
}

fn tasks_wait(tasks: Option<&Vec<Value>>) -> bool {
    let Some(arr) = tasks else {
        return false;
    };
    for task in arr {
        if task["status"].as_str() == Some("waiting_user") {
            return true;
        }
        if tasks_wait(task["subtasks"].as_array()) {
            return true;
        }
    }
    false
}

fn goal_waits_on_user(plan: &Value) -> bool {
    plan["runner"]["status"].as_str() == Some("waiting_user")
        || tasks_wait(plan["tasks"].as_array())
}

pub fn handle_bot_list_history(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let obj = params_val.as_object();
    let unscoped = obj.and_then(|o| o.get("unscoped")).and_then(Value::as_bool) == Some(true);
    let mut folder = obj
        .and_then(|o| o.get("workspacePath"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if !unscoped
        && folder.is_empty()
        && let Some(ws_id) = obj
            .and_then(|o| o.get("workspaceId"))
            .and_then(Value::as_str)
            .filter(|s| is_valid_workspace_id(s))
    {
        let profile_active = BotProfileStore::new(&ctx.config.data_home)
            .read(ws_id)
            .is_some_and(|p| p.is_active());
        if profile_active
            && let Ok(Some(entry)) = ProjectRegistry::new(&ctx.config.data_home).get(ws_id)
        {
            folder = entry.path;
        }
    }
    if !unscoped && folder.is_empty() {
        return Ok(json!({ "ok": true, "history": [], "goals": [] }));
    }

    let conv_store = ConversationStore::new(&ctx.config.data_home);
    let conversations = match conv_store.list_conversations_view(&ConversationListQuery {
        workspace_path: None,
        statuses: None,
        roles: None,
        include_message_count: false,
        ..Default::default()
    }) {
        Ok(Value::Array(items)) => items,
        Ok(_) => Vec::new(),
        Err(err) => {
            return Ok(json!({
                "ok": false,
                "code": "CONVERSATION_REQUIRED",
                "message": err.code(),
            }));
        }
    };

    let mut history: Vec<Value> = Vec::new();
    for meta in conversations {
        let Some(id) = meta["id"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        if meta["role"].as_str().is_some_and(|r| !r.trim().is_empty()) {
            continue;
        }
        let status = meta["status"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("active");
        if status == "archived" {
            continue;
        }
        let conv_folder = meta["workspacePath"].as_str().filter(|s| !s.is_empty());
        if unscoped {
            let has_thread_owner = !meta["parentConversationId"].is_null()
                || meta["runtimeExecution"]["attribution"]["role"] == "matter_thread";
            if conv_folder.is_some() || has_thread_owner {
                continue;
            }
        } else if conv_folder != Some(folder.as_str()) {
            continue;
        }
        let updated_at = meta["updatedAt"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| meta["createdAt"].as_str())
            .unwrap_or("");
        history.push(json!({
            "id": id,
            "title": meta["title"].as_str().unwrap_or(""),
            "workspacePath": conv_folder.map(Value::from).unwrap_or(Value::Null),
            "updatedAt": updated_at,
            "status": status,
        }));
    }
    history.sort_by(|a, b| {
        b["updatedAt"]
            .as_str()
            .unwrap_or("")
            .cmp(a["updatedAt"].as_str().unwrap_or(""))
    });

    let mut goals = Vec::new();
    if !unscoped {
        let history_ids: HashSet<String> = history
            .iter()
            .filter_map(|item| item["id"].as_str().map(str::to_owned))
            .collect();
        let plans = match GoalPlanIndex::read(&ctx.config.data_home) {
            Ok(plans) => plans,
            Err(_) => return Ok(ok_fail("GOAL_PLANS_UNAVAILABLE")),
        };
        for plan in plans.workspace_plans(&folder, &history_ids) {
            if js_truthy(plan.get("delegationOrigin")) {
                continue;
            }
            let status = plan["status"].as_str().unwrap_or("");
            if TERMINAL_GOAL_STATUSES.contains(&status) {
                continue;
            }
            let Some(plan_id) = plan["planId"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let plan_path = plan["targetWorkspacePath"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    plan["originWorkspacePath"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                })
                .or_else(|| plan["workspacePath"].as_str())
                .unwrap_or("");
            let conv_id = plan["conversationId"].as_str().unwrap_or("");
            let in_workspace =
                plan_path == folder || (!conv_id.is_empty() && history_ids.contains(conv_id));
            if !in_workspace {
                continue;
            }
            let title = plan["title"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| plan["goal"].as_str())
                .unwrap_or("");
            goals.push(json!({
                "planId": plan_id,
                "conversationId": conv_id,
                "title": title,
                "status": status,
                "waitingUser": goal_waits_on_user(&plan),
                "updatedAt": plan["updatedAt"].as_str().unwrap_or(""),
            }));
        }
    }

    Ok(json!({
        "ok": true,
        "history": history,
        "goals": goals,
    }))
}

pub fn handle_bot_search(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let query = params_val
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("");
    let workspace_id = params_val
        .get("workspaceId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let limit = params_val
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(50);

    let (items, hits) = ctx
        .bot_search
        .lock()
        .unwrap_or_else(|lock| lock.into_inner())
        .search(query, workspace_id, limit);

    Ok(json!({ "ok": true, "items": items, "hits": hits }))
}

fn browser_card_arguments(
    ctx: &ServerContext,
    approval: &Value,
    pending: &peer_protocol::ConversationPendingTool,
) -> Option<Value> {
    use peer_protocol::browser::{BrowserCapability, BrowserOriginScope, approval_scope_digest};
    let cap = BrowserCapability::from_id(&pending.capability_id)?;
    let workspace = approval["workspaceId"].as_str()?;
    let binding = pending.admission.as_ref()?;
    let policy = PolicyStore::new(&ctx.config.data_home)
        .read_existing(workspace)
        .ok()?;
    let policy_revision = format!(
        "bot:{workspace}:{}:{}",
        policy.conversation_id, policy.revision
    );
    if pending.phase != peer_protocol::ConversationDispatchPhase::Prepared
        || approval["capabilityId"] != pending.capability_id
        || binding.bot_conversation_id != policy.conversation_id
        || binding.policy_revision != policy_revision
        || !ctx.project_host.host().holds_lease(workspace)
        || peer_project_agent::parse_iso_ms(approval["deadlineAt"].as_str()?)?
            <= chrono::Utc::now().timestamp_millis()
    {
        return None;
    }
    let suggested: Option<peer_protocol::vault::VaultScopeConstraint> = approval
        .get("suggestedRuleScope")
        .map(|scope| serde_json::from_value(scope.clone()))
        .transpose()
        .ok()?;
    let persistent = suggested.is_some();
    if (persistent && approval["allowedDecisions"] != json!(["allow_once", "allow_always", "deny"]))
        || (!persistent
            && (approval["allowedDecisions"] != json!(["allow_once", "deny"])
                || approval["persistentRuleBlockedReason"]
                    != "CAPABILITY_OR_SCOPE_NOT_PERSISTABLE"))
        || (persistent && approval.get("persistentRuleBlockedReason").is_some())
    {
        return None;
    }
    let scope = &approval["approvalScope"];
    let digest = approval_scope_digest(
        cap.names().1,
        &pending.tool_call_id,
        &pending.args_digest,
        scope,
        suggested.as_ref(),
    )
    .ok()?;
    let (_, stamp) = approval["approvalId"].as_str()?.rsplit_once('-')?;
    if stamp != digest {
        return None;
    }
    if let Some(origin) = scope.get("browserOrigin") {
        let expected = peer_protocol::approval_args_digest(
            &json!({"operation":pending.args_digest,"scope":scope}),
        )
        .ok()?;
        if approval["argsDigest"] != expected || approval.get("suggestedRuleScope").is_some() {
            return None;
        }
        let origin: BrowserOriginScope = serde_json::from_value(origin.clone()).ok()?;
        let mut review = json!({"origin":format!("{}://{}:{}",origin.scheme,origin.host,origin.port),"localPreview":scope["localPreview"].as_bool()?});
        if let Some(action) = scope.get("action") {
            review["action"] = action.clone();
        }
        Some(review)
    } else {
        if approval["argsDigest"] != pending.args_digest
            || approval
                .get("suggestedRuleScope")
                .is_some_and(|suggested| suggested != &scope["originScope"])
        {
            return None;
        }
        scope
            .get("arguments")
            .filter(|value| value.is_object())
            .cloned()
    }
}

fn list_direct_turn_approval_cards(ctx: &ServerContext, params: &Value) -> Value {
    let (Some(workspace), Some(conversation)) = (
        params["workspaceId"].as_str(),
        params["conversationId"].as_str(),
    ) else {
        return ok_fail("INVALID_INPUT");
    };
    if !is_valid_workspace_id(workspace) {
        return ok_fail("INVALID_INPUT");
    }
    let home = &ctx.config.data_home;
    let store = ConversationStore::new(home);
    let mut cards = Vec::new();
    let logical = BotProfileStore::new(home)
        .read(workspace)
        .filter(|p| p.is_active())
        .and_then(|p| {
            let b = p.registration_id?;
            let k = peer_store::matter::v10::MatterKernelV10::open_live_readonly(home).ok()?;
            let l = k.logical_for_bot(workspace, &b).ok()??;
            if conversation != l && p.agent_conversation_id.as_deref() != Some(conversation) {
                return None;
            }
            Some((
                l.clone(),
                k.foreground_approvals(workspace, &b, &l, chrono::Utc::now().timestamp_millis())
                    .unwrap_or_default(),
            ))
        });
    let conversation = logical.as_ref().map_or(conversation, |(l, _)| l.as_str());
    let runs = match logical.as_ref() {
        Some((_, rows)) => rows
            .iter()
            .map(|(run, rows)| (run.clone(), Some(rows)))
            .collect::<Vec<_>>(),
        None => store
            .read_conversation_execution(conversation)
            .ok()
            .flatten()
            .into_iter()
            .map(|run| (run, None))
            .collect(),
    };
    for (run, private) in runs {
        if run.attribution["workspaceId"] == workspace
            && matches!(
                run.attribution["role"].as_str(),
                Some("project_agent" | "matter_thread" | "group_speaker" | "routine_run")
            )
            && let Ok(approvals) = ApprovalStore::new(home).list_project_turn(
                workspace,
                conversation,
                &run.identity.stream_id,
            )
        {
            for approval in approvals {
                if approval["state"] != "open" {
                    if approval["capabilityId"]
                        .as_str()
                        .and_then(peer_protocol::browser::BrowserCapability::from_id)
                        .is_some()
                        && !matches!(approval["state"].as_str(), Some("approved" | "denied"))
                    {
                        continue;
                    }
                    if let Some(card) =
                        peer_project_agent::cards::project_direct_tool_approval_card(&approval, "")
                    {
                        cards.push(card);
                    }
                    continue;
                }
                if run.phase != peer_protocol::ConversationExecutionPhase::Active
                    || approval["approvalId"]
                        .as_str()
                        .and_then(|id| ctx.project_host.is_live_approval_mirrored(id))
                        != Some(false)
                {
                    continue;
                }
                if private.is_some()
                    && !peer_store::matter::v10::MatterKernelV10::open_live(home)
                        .and_then(|k| {
                            k.approval_live(
                                workspace,
                                conversation,
                                &run.identity.stream_id,
                                approval["approvalId"].as_str().unwrap_or_default(),
                                chrono::Utc::now().timestamp_millis(),
                            )
                        })
                        .unwrap_or(false)
                {
                    continue;
                }
                let Some(pending) = run.pending_tools.iter().find(|pending| {
                    let browser =
                        peer_protocol::browser::BrowserCapability::from_id(&pending.capability_id)
                            .is_some();
                    let phase_bound = match pending.phase {
                        peer_protocol::ConversationDispatchPhase::Prepared if browser => {
                            approval["capabilityId"] == pending.capability_id
                        }
                        peer_protocol::ConversationDispatchPhase::Prepared => {
                            approval["argsDigest"] == pending.args_digest
                        }
                        peer_protocol::ConversationDispatchPhase::Dispatching => {
                            matches!(
                                pending.capability_id.as_str(),
                                "local.git.query" | "local.search.aggregate"
                            ) && approval["approvalScope"].is_object()
                                && approval["argsDigest"] != pending.args_digest
                        }
                        _ => false,
                    };
                    phase_bound
                        && approval["toolCallId"] == pending.tool_call_id
                        && approval["operationArgsDigest"] == pending.args_digest
                        && pending.admission.as_ref().is_some_and(|admission| {
                            admission.workspace_id == workspace
                                && (!browser || admission.host_epoch == run.owner.host_id)
                                && approval["policyRevision"] == admission.policy_revision
                        })
                }) else {
                    continue;
                };
                let messages = if let Some(rows) = private {
                    rows.iter()
                        .filter(|m| m["id"] == pending.message_id)
                        .cloned()
                        .collect()
                } else if let Ok(snapshot) =
                    store.read_committed_message(conversation, &pending.message_id)
                {
                    snapshot.history.messages
                } else {
                    continue;
                };
                let Some(step) = messages
                    .iter()
                    .flat_map(|row| row["segments"].as_array().into_iter().flatten())
                    .find(|step| {
                        step["type"] == "tool-call"
                            && step["toolCallId"] == pending.tool_call_id
                            && peer_protocol::browser::matches_recorded_arguments(
                                &pending.capability_id,
                                &step["args"],
                                &pending.args_digest,
                            )
                    })
                else {
                    continue;
                };
                let Some(mut review) = approval["approvalReview"]
                    .as_str()
                    .and_then(|text| serde_json::from_str::<Value>(text).ok())
                    .filter(Value::is_object)
                else {
                    continue;
                };
                if let Some(cap) =
                    peer_protocol::browser::BrowserCapability::from_id(&pending.capability_id)
                {
                    let Some(arguments) = browser_card_arguments(ctx, &approval, pending) else {
                        continue;
                    };
                    if step["tool"] != cap.names().0 {
                        continue;
                    }
                    review["arguments"] = arguments;
                } else if pending.capability_id == "local.page.update" {
                    let args = &review["arguments"];
                    review["arguments"] = json!({"pageId":args["pageId"],"expectedRevision":args["expectedRevision"],"restoreRevision":args["restoreRevision"]});
                }
                review["writeScopes"] = json!(pending.declared_scopes);
                review["approvalScope"] = approval["approvalScope"].clone();
                let show = serde_json::to_string_pretty(&review).unwrap_or_default();
                // A truncated command or path must not be offered for confirmation.
                if show.len() <= 32_768
                    && !show.is_empty()
                    && let Some(card) = peer_project_agent::cards::project_direct_tool_approval_card(
                        &approval, &show,
                    )
                {
                    cards.push(card);
                }
            }
        }
    }
    // Include durable terminal global bot creation approval receipts from the ledger
    // (parity with retired global-concierge-presentation.mjs).
    if BotProfileStore::new(home)
        .read(workspace)
        .is_some_and(|p| p.is_global())
    {
        let file = home
            .join("project-runtime")
            .join(workspace)
            .join("approvals.jsonl");
        if file.is_file() {
            let mut folded: Vec<(String, Value)> = Vec::new();
            let mut pos: HashMap<String, usize> = HashMap::new();
            ApprovalStore::fold_legacy_file(&file, &mut folded, &mut pos, |row| {
                ApprovalStore::is_project_turn(row)
                    && matches!(
                        row["capabilityId"].as_str(),
                        Some(
                            "local.project.concierge.create"
                                | "local.peer_control.global_bot_create"
                        )
                    )
                    && matches!(
                        row["state"].as_str(),
                        Some("approved" | "denied" | "cancelled" | "expired")
                    )
                    && row["workspaceId"].as_str() == Some(workspace)
                    && row["conversationId"].as_str() == Some(conversation)
            });
            let mut card_index: HashMap<String, usize> = cards
                .iter()
                .enumerate()
                .filter_map(|(idx, card)| Some((card["cardId"].as_str()?.to_owned(), idx)))
                .collect();
            for (_, row) in folded {
                let (
                    Some(approval_id),
                    Some(cap_id),
                    Some(turn_id),
                    Some(tool_call_id),
                    Some(state),
                ) = (
                    row["approvalId"].as_str().filter(|s| !s.is_empty()),
                    row["capabilityId"].as_str(),
                    row["turnId"].as_str().filter(|s| !s.is_empty()),
                    row["toolCallId"].as_str().filter(|s| !s.is_empty()),
                    row["state"].as_str(),
                )
                else {
                    continue;
                };
                let card_id = format!("card:approval:{approval_id}");
                let review_json =
                    serde_json::to_string(&json!({ "approvalScope": row["approvalScope"] }))
                        .unwrap_or_else(|_| "{}".to_owned());
                let card = json!({
                    "cardId": card_id,
                    "kind": "approval",
                    "content": cap_id,
                    "resolvedState": "resolved",
                    "resolution": { "state": state },
                    "actions": [],
                    "approvalReview": review_json,
                    "refs": {
                        "approvalId": approval_id,
                        "capabilityId": cap_id,
                        "conversationId": conversation,
                        "turnId": turn_id,
                        "toolCallId": tool_call_id,
                        "decisionReason": row["decisionReason"],
                    },
                });
                if let Some(&idx) = card_index.get(&card_id) {
                    cards[idx] = card;
                } else {
                    card_index.insert(card_id, cards.len());
                    cards.push(card);
                }
            }
        }
    }
    json!({"ok":true,"approvals":[],"directCards":cards})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_observation_does_not_bootstrap_or_register() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let ws = "test-workspace";
        let store = PolicyStore::new(home);
        let read = || read_workspace_access_policy(home, ws);
        assert_eq!(read()["code"], "NOT_FOUND");
        BotProfileStore::new(home)
            .create(&peer_project_agent::CreateBotProfile {
                workspace_id: ws,
                display_name: "First",
                managed: false,
                agent_conversation_id: "conversation",
                avatar_salt: "",
            })
            .unwrap();
        assert_eq!(read()["code"], "POLICY_UNAVAILABLE");
        assert!(!home.join("project-runtime/bot-access.sqlite").exists());
        let now = now_iso();
        store
            .initialize(LocalAccessLevel::AskBeforeLocal, &now, None)
            .unwrap();
        let saved = store.read_existing(ws).unwrap();
        assert_eq!(read()["policy"], json!(saved));
        assert_eq!(read()["policy"], json!(saved));
    }

    #[test]
    fn folder_creation_never_bootstraps_missing_authority_or_accepts_an_empty_binding() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let ws = "test-workspace";
        assert_eq!(register_new_folder_bot(home, ws, ""), Err("OUT_OF_SCOPE"));
        assert_eq!(register_new_folder_bot(home, ws, "conversation"), Ok(()));
        assert!(!home.join("project-runtime/bot-access.sqlite").exists());
        let store = PolicyStore::new(home);
        assert!(store.read_existing(ws).is_err());
    }

    #[test]
    fn base64_encoder_matches_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(
            encode_base64(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
            "iVBORw0KGgo="
        );
    }
}
